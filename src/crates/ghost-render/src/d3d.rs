//! 预览的 GPU 缓存与交换链。只在尺寸变化时重建纹理/视图，帧池不会被 Present 占用。
use ghost_capture::{Device, Frame};
use ghost_core::{Rect, Viewport};
use ghost_win32::PlatformError;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HWND, RECT},
        Graphics::{
            Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile, ID3DBlob},
            Direct3D11::*,
            DirectComposition::{
                DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget,
                IDCompositionVisual,
            },
            Dxgi::{Common::*, *},
        },
        UI::WindowsAndMessaging::GetClientRect,
    },
    core::{Interface, PCSTR, Result, s},
};

type Size = (u32, u32);
const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const SAMPLE: DXGI_SAMPLE_DESC = DXGI_SAMPLE_DESC {
    Count: 1,
    Quality: 0,
};

fn platform<T>(
    operation: &'static str,
    result: Result<T>,
) -> std::result::Result<T, PlatformError> {
    result.map_err(|e| PlatformError {
        operation,
        code: e.code().0 as u32,
    })
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    const HLSL: &[u8] = include_bytes!("../shaders/preview.hlsl");
    let mut blob = None;
    // SAFETY: 只编译随二进制打包的着色器，静态入口和目标均为 NUL 结尾。
    unsafe {
        D3DCompile(
            HLSL.as_ptr().cast(),
            HLSL.len(),
            None,
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut blob,
            None,
        )?
    };
    blob.ok_or_else(|| E_FAIL.into())
}

fn bytecode(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: 编译产物非空且不可变；切片借用期不超过 blob。
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

struct Pipeline {
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
}

/// 与 preview.hlsl 的三个 float4 一一对应。矩形为源像素边界，不随帧内容更新。
#[repr(C)]
struct Constants {
    source: [f32; 4],
    scale: [f32; 4],
    outline: [f32; 4],
}

impl Constants {
    fn new(size: Size, view: Viewport, outline: Option<Rect>) -> Self {
        let bounds = |r: Rect| {
            let (x, y) = (r.x as f32, r.y as f32);
            [x, y, x + r.width.get() as f32, y + r.height.get() as f32]
        };
        let (s, c) = (view.source, view.content);
        Self {
            source: bounds(s),
            scale: [
                1. / size.0 as f32,
                1. / size.1 as f32,
                c.width.get() as f32 / s.width.get() as f32,
                c.height.get() as f32 / s.height.get() as f32,
            ],
            outline: outline.map_or([0.; 4], bounds),
        }
    }
}

impl Pipeline {
    fn new(device: &ID3D11Device) -> Result<Self> {
        let (mut vertex, mut pixel, mut sampler) = (None, None, None);
        let desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            ..Default::default()
        };
        // SAFETY: 字节码匹配两个着色器阶段；局部输出槽在调用期间有效。
        unsafe {
            device.CreateVertexShader(
                bytecode(&compile(s!("vertex"), s!("vs_4_0"))?),
                None,
                Some(&mut vertex),
            )?;
            device.CreatePixelShader(
                bytecode(&compile(s!("pixel"), s!("ps_4_0"))?),
                None,
                Some(&mut pixel),
            )?;
            device.CreateSamplerState(&desc, Some(&mut sampler))?;
        }
        Ok(Self {
            vertex: vertex.ok_or(E_FAIL)?,
            pixel: pixel.ok_or(E_FAIL)?,
            sampler: sampler.ok_or(E_FAIL)?,
        })
    }
}

struct Cached {
    size: Size,
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
}

impl Cached {
    fn new(device: &ID3D11Device, size: Size) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: FORMAT,
            SampleDesc: SAMPLE,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let (mut texture, mut view) = (None, None);
        // SAFETY: 纹理仅供 GPU 复制和采样，默认视图覆盖整个单层纹理。
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.ok_or(E_FAIL)?;
            device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
            Ok(Self {
                size,
                texture,
                view: view.ok_or(E_FAIL)?,
            })
        }
    }
}

/// 一份可复用的 GPU 纹理和管线，源的所有交换链只读借用。
pub struct SharedFrame<'a> {
    device: &'a Device,
    composition: Option<IDCompositionDevice>,
    dxgi: IDXGIDevice1,
    chains: Cell<usize>,
    present_limit: Cell<u32>,
    context: ID3D11DeviceContext,
    pipeline: Pipeline,
    image: RefCell<Option<Cached>>,
    updates: Cell<u64>,
}

impl<'a> SharedFrame<'a> {
    pub fn new(device: &'a Device) -> std::result::Result<Rc<Self>, PlatformError> {
        let d3d = device.d3d();
        // SAFETY: 即时上下文仅在设备所属 UI 线程串行提交。
        let context = platform("GetImmediateContext", unsafe { d3d.GetImmediateContext() })?;
        Ok(Rc::new(Self {
            device,
            composition: None,
            dxgi: platform("IDXGIDevice1", d3d.cast())?,
            chains: Cell::new(0),
            present_limit: Cell::new(0),
            context,
            pipeline: platform("D3D11.Pipeline", Pipeline::new(d3d))?,
            image: RefCell::new(None),
            updates: Cell::new(0),
        }))
    }

    /// 仅在创建视图前或整批撤销后切换；独占借用确保没有交换链引用旧设备。
    pub fn set_composition(&mut self, enabled: bool) -> std::result::Result<(), PlatformError> {
        self.composition = if enabled {
            // SAFETY: UI 线程使用本源捕获和呈现共用的 DXGI 设备。
            Some(platform("DCompositionCreateDevice", unsafe {
                DCompositionCreateDevice(&self.dxgi)
            })?)
        } else {
            None
        };
        Ok(())
    }

    pub fn uses_composition(&self) -> bool {
        self.composition.is_some()
    }

    pub fn updates(&self) -> u64 {
        self.updates.get()
    }

    /// 复制视图失败时核对共享设备是否仍可用，不能把设备丢失误判为单窗失败。
    pub fn check_device(&self) -> std::result::Result<(), PlatformError> {
        // SAFETY: 仅读取本帧所绑定的 D3D11 设备状态。
        platform("GetDeviceRemovedReason", unsafe {
            self.device.d3d().GetDeviceRemovedReason()
        })
    }

    fn sync_present_limit(&self) -> Result<()> {
        // IDXGIDevice1 按整个设备限制排队的 Present，而非每条交换链。
        let limit = present_limit(self.uses_composition(), self.chains.get());
        if self.present_limit.get() != limit {
            // SAFETY: 仅在 UI 线程切换，1..=16 为 DXGI 支持的范围。
            unsafe {
                self.dxgi.SetMaximumFrameLatency(limit)?;
            }
            self.present_limit.set(limit);
        }
        Ok(())
    }

    /// 只复制 WGC 有效内容；可在归还帧后、源静止期间继续缩放。
    pub fn cache(&self, frame: Frame<'_>) -> std::result::Result<(), PlatformError> {
        let mut image = self.image.borrow_mut();
        if image.as_ref().map(|v| v.size) != Some(frame.size) {
            *image = Some(platform(
                "CreateTexture2D",
                Cached::new(self.device.d3d(), frame.size),
            )?);
        }
        let cache = image.as_ref().unwrap();
        let area = D3D11_BOX {
            right: cache.size.0,
            bottom: cache.size.1,
            back: 1,
            ..Default::default()
        };
        // SAFETY: 同设备、同格式、单采样。帧池尺寸稳定后才借出帧，复制范围为有效内容。
        unsafe {
            self.context.CopySubresourceRegion(
                &cache.texture,
                0,
                0,
                0,
                0,
                frame.texture,
                0,
                Some(&area),
            )
        };
        self.updates.set(self.updates.get() + 1);
        Ok(())
    }
}

fn present_limit(composed: bool, chains: usize) -> u32 {
    // 单窗合成路径允许双缓冲排队；HWND 保持原上限。多窗按活跃交换链计。
    chains.clamp(if composed { 2 } else { 1 }, 16) as u32
}

fn descriptor(composed: bool) -> DXGI_SWAP_CHAIN_DESC1 {
    let (effect, alpha) = if composed {
        (
            DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            DXGI_ALPHA_MODE_PREMULTIPLIED,
        )
    } else {
        (DXGI_SWAP_EFFECT_FLIP_DISCARD, DXGI_ALPHA_MODE_IGNORE)
    };
    DXGI_SWAP_CHAIN_DESC1 {
        Format: FORMAT,
        SampleDesc: SAMPLE,
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        Scaling: DXGI_SCALING_STRETCH,
        SwapEffect: effect,
        AlphaMode: alpha,
        ..Default::default()
    }
}

pub struct SwapChain<'a> {
    constants: ID3D11Buffer,
    // 随视图在 UI 线程释放，顺序为合成树、RTV、交换链、共享设备；均先于 HWND。
    _composition: Option<(IDCompositionTarget, IDCompositionVisual)>,
    target: Option<ID3D11RenderTargetView>,
    chain: IDXGISwapChain1,
    frame: Rc<SharedFrame<'a>>,
    size: Size,
    last: Option<(Size, Option<Viewport>, Option<Rect>)>,
}

impl Drop for SwapChain<'_> {
    fn drop(&mut self) {
        self.frame.chains.set(self.frame.chains.get() - 1);
    }
}

impl<'a> SwapChain<'a> {
    pub fn new(device: &'a Device, hwnd: u64) -> std::result::Result<Self, PlatformError> {
        Self::shared(&SharedFrame::new(device)?, hwnd)
    }

    pub fn shared(
        frame: &Rc<SharedFrame<'a>>,
        hwnd: u64,
    ) -> std::result::Result<Self, PlatformError> {
        let hwnd = HWND(hwnd as _);
        let d3d = frame.device.d3d();
        // 每个交换链独立记忆坐标，重画其他视图不会覆盖本视图的常量。
        let mut constants = None;
        let buffer = D3D11_BUFFER_DESC {
            ByteWidth: size_of::<Constants>() as u32,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
            ..Default::default()
        };
        let mut desc = descriptor(frame.uses_composition());
        // SAFETY: 预览 HWND 在交换链之前创建、之后销毁。合成树只连接同设备资源。
        unsafe {
            let factory: IDXGIFactory2 = platform(
                "D3D11.Preview",
                frame
                    .dxgi
                    .GetAdapter()
                    .and_then(|adapter| adapter.GetParent()),
            )?;
            let (chain, composition) = if let Some(device) = &frame.composition {
                // 合成链要求显式非零尺寸，首帧仍按 PMv2 物理客户区校准。
                let mut rect = RECT::default();
                platform("GetClientRect", GetClientRect(hwnd, &mut rect))?;
                desc.Width = rect.right.max(1) as u32;
                desc.Height = rect.bottom.max(1) as u32;
                let chain = platform(
                    "CreateSwapChainForComposition",
                    factory.CreateSwapChainForComposition(d3d, &desc, None),
                )?;
                let target = platform(
                    "CreateTargetForHwnd",
                    device.CreateTargetForHwnd(hwnd, true),
                )?;
                let visual = platform("CreateVisual", device.CreateVisual())?;
                platform("SetContent", visual.SetContent(&chain))?;
                platform("SetRoot", target.SetRoot(&visual))?;
                platform("DirectComposition.Commit", device.Commit())?;
                (chain, Some((target, visual)))
            } else {
                let chain = platform(
                    "D3D11.Preview",
                    factory.CreateSwapChainForHwnd(d3d, hwnd, &desc, None, None),
                )?;
                platform(
                    "D3D11.Preview",
                    factory.MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER),
                )?;
                (chain, None)
            };
            platform(
                "D3D11.Preview",
                d3d.CreateBuffer(&buffer, None, Some(&mut constants)),
            )?;
            let constants = platform("D3D11.Preview", constants.ok_or_else(|| E_FAIL.into()))?;
            frame.chains.set(frame.chains.get() + 1);
            Ok(Self {
                frame: Rc::clone(frame),
                constants,
                chain,
                _composition: composition,
                target: None,
                size: (0, 0),
                last: None,
            })
        }
    }

    /// 只复制 WGC 有效内容；可在归还帧后、源静止期间继续缩放。
    pub fn cache(&mut self, frame: Frame<'_>) -> std::result::Result<(), PlatformError> {
        self.frame.cache(frame)
    }

    /// 隐藏后共享纹理仍可能被其他视图更新，重现时即使布局相同也要重绘。
    pub fn invalidate(&mut self) {
        self.last = None;
    }

    /// 没有新帧且客户区未变化时不提交 GPU 工作。
    pub fn present(&mut self, size: Size, fresh: bool) -> std::result::Result<bool, PlatformError> {
        let view = self
            .frame
            .image
            .borrow()
            .as_ref()
            .and_then(|image| Viewport::fit(image.size, None, size));
        self.present_view(size, fresh, view, None)
    }

    /// 无交集时只清黑。框选或客户区变化可重画缓存，不必等下一个 WGC 帧。
    pub fn present_view(
        &mut self,
        size: Size,
        fresh: bool,
        view: Option<Viewport>,
        outline: Option<Rect>,
    ) -> std::result::Result<bool, PlatformError> {
        let Some(source_size) = self.frame.image.borrow().as_ref().map(|v| v.size) else {
            return Ok(false);
        };
        let layout = (source_size, view, outline);
        let changed = self.last != Some(layout);
        if size.0 == 0
            || size.1 == 0
            || (!changed && size == self.size && (!fresh || view.is_none()))
        {
            return Ok(false);
        }
        platform("SetMaximumFrameLatency", self.frame.sync_present_limit())?;
        let operation = if self.frame.uses_composition() {
            "DirectComposition.Present"
        } else {
            "DXGI.Present"
        };
        platform(operation, self.draw(size, view, outline, changed))?;
        self.last = Some(layout);
        Ok(true)
    }

    fn draw(
        &mut self,
        size: Size,
        view: Option<Viewport>,
        outline: Option<Rect>,
        changed: bool,
    ) -> Result<()> {
        let image = self.frame.image.borrow();
        let image = image.as_ref().unwrap();
        let context = &self.frame.context;
        let pipeline = &self.frame.pipeline;
        // SAFETY: 所有视图均来自同一设备。解绑定并丢弃旧 RTV 后才 ResizeBuffers；
        // 每次提交后解除 SRV / RTV 绑定，下一次可直接复制新内容。
        unsafe {
            if self.size != size {
                // 首帧也要以 PMv2 客户区的物理尺寸校准。DXGI 创建时的默认尺寸可能
                // 已被 DPI 虚拟化，或窗口在首帧到来前已移动、缩放。
                self.target = None;
                self.chain.ResizeBuffers(
                    0,
                    size.0,
                    size.1,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
                let buffer: ID3D11Texture2D = self.chain.GetBuffer(0)?;
                self.frame.device.d3d().CreateRenderTargetView(
                    &buffer,
                    None,
                    Some(&mut self.target),
                )?;
                self.size = size;
            }
            let target = self.target.as_ref().ok_or(E_FAIL)?;
            context.ClearRenderTargetView(target, &[0., 0., 0., 1.]);
            let Some(view) = view else {
                return self.chain.Present(0, DXGI_PRESENT(0)).ok();
            };
            if changed {
                let constants = Constants::new(image.size, view, outline);
                // 源内存恰好覆盖常量缓冲，UpdateSubresource 在返回前取得副本。
                context.UpdateSubresource(
                    &self.constants,
                    0,
                    None,
                    (&raw const constants).cast(),
                    0,
                    0,
                );
            }
            context.OMSetRenderTargets(Some(std::slice::from_ref(&self.target)), None);
            let r = view.content;
            context.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: r.x as f32,
                TopLeftY: r.y as f32,
                Width: r.width.get() as f32,
                Height: r.height.get() as f32,
                MinDepth: 0.,
                MaxDepth: 1.,
            }]));
            context.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            context.VSSetShader(&pipeline.vertex, None);
            context.PSSetShader(&pipeline.pixel, None);
            context.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            context.PSSetShaderResources(0, Some(&[Some(image.view.clone())]));
            context.PSSetSamplers(0, Some(&[Some(pipeline.sampler.clone())]));
            context.Draw(3, 0);
            context.PSSetShaderResources(0, Some(&[None]));
            context.OMSetRenderTargets(None, None);
            self.chain.Present(0, DXGI_PRESENT(0)).ok()
        }
    }
}

#[test]
fn presentation_path_tracks_live_chains_and_preserves_hwnd_defaults() {
    for (composed, single, effect, alpha) in [
        (
            false,
            1,
            DXGI_SWAP_EFFECT_FLIP_DISCARD,
            DXGI_ALPHA_MODE_IGNORE,
        ),
        (
            true,
            2,
            DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            DXGI_ALPHA_MODE_PREMULTIPLIED,
        ),
    ] {
        assert_eq!(
            [1, 2, 3, 17, 2, 1].map(|n| present_limit(composed, n)),
            [single, 2, 3, 16, 2, single]
        );
        let desc = descriptor(composed);
        assert_eq!(desc.SwapEffect, effect);
        assert_eq!(desc.AlphaMode, alpha);
        assert_eq!(desc.BufferCount, 2);
        assert_eq!(desc.Scaling, DXGI_SCALING_STRETCH);
    }
}

#[test]
fn preview_shader_compiles_and_receives_pixel_edges() {
    compile(s!("vertex"), s!("vs_4_0")).unwrap();
    compile(s!("pixel"), s!("ps_4_0")).unwrap();
    let size = (640, 360);
    let view = Viewport::fit(size, Rect::new(639, 359, 1, 1), (480, 420)).unwrap();
    let c = Constants::new(size, view, None);
    assert_eq!(size_of::<Constants>(), 48);
    assert_eq!(c.source, [639., 359., 640., 360.]);
    assert_eq!(c.scale, [1. / 640., 1. / 360., 420., 420.]);
    assert_eq!(c.outline, [0.; 4]);
}
