//! WGC 线程只发送唤醒信号。帧始终留在两槽帧池，在 UI 线程借出、使用、归还。
use ghost_core::SourceId;
use ghost_win32::PlatformError;
use std::{cell::Cell, marker::PhantomData, rc::Rc, sync::Arc};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{E_FAIL, HWND},
        Graphics::{Direct3D::D3D_DRIVER_TYPE_HARDWARE, Direct3D11::*, Dxgi::IDXGIDevice},
        System::{
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
            WinRT::{
                Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                Graphics::Capture::IGraphicsCaptureItemInterop,
                RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize,
            },
        },
    },
    core::{Error, Interface, factory},
};

const SLOTS: i32 = 2;
const FORMAT: DirectXPixelFormat = DirectXPixelFormat::B8G8R8A8UIntNormalized;

fn at(operation: &'static str) -> impl FnOnce(Error) -> PlatformError {
    move |e| PlatformError {
        operation,
        code: e.code().0 as u32,
    }
}

struct Apartment(PhantomData<Rc<()>>);
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 仅在 RoInitialize 成功后构造，!Send，最后一个设备引用释放后在原线程配对。
        unsafe { RoUninitialize() }
    }
}

/// 一个 UI 线程共享同一硬件设备。会话、渲染器的生命周期均受设备约束。
pub struct Device {
    d3d: ID3D11Device,
    bridge: IDirect3DDevice,
    frequency: i64,
    sessions: Cell<u64>,
    _apartment: Apartment,
}

impl Device {
    pub fn new() -> Result<Self, PlatformError> {
        // SAFETY: 当前线程在使用 WinRT 前初始化；随后由局部守卫管理。
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(at("RoInitialize"))?;
        let apartment = Apartment(PhantomData);
        let mut d3d = None;
        let mut frequency = 0;
        // SAFETY: 默认硬件适配器、有效输出槽。D3D11 与 WGC 共享设备，启用运行时多线程保护。
        let (d3d, bridge) = unsafe {
            QueryPerformanceFrequency(&mut frequency).map_err(at("QueryPerformanceFrequency"))?;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )
            .map_err(at("D3D11CreateDevice"))?;
            let d3d = d3d.ok_or_else(|| at("D3D11CreateDevice")(E_FAIL.into()))?;
            let _ = d3d
                .GetImmediateContext()
                .and_then(|c| c.cast::<ID3D11Multithread>())
                .map_err(at("ID3D11Multithread"))?
                .SetMultithreadProtected(true);
            let dxgi: IDXGIDevice = d3d.cast().map_err(at("IDXGIDevice"))?;
            let bridge = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
                .and_then(|p| p.cast::<IDirect3DDevice>())
                .map_err(at("CreateDirect3D11DeviceFromDXGIDevice"))?;
            (d3d, bridge)
        };
        Ok(Self {
            d3d,
            bridge,
            frequency,
            sessions: Cell::new(0),
            _apartment: apartment,
        })
    }

    pub fn d3d(&self) -> &ID3D11Device {
        &self.d3d
    }

    pub fn capture_supported(&self) -> Result<bool, PlatformError> {
        GraphicsCaptureSession::IsSupported().map_err(at("GraphicsCaptureSession.IsSupported"))
    }

    /// 实际创建过的 WGC 会话数（按设备累计，换池不另计）。
    pub fn capture_sessions(&self) -> u64 {
        self.sessions.get()
    }

    /// QPC 与 WGC SystemRelativeTime 使用同一时基；不可采样时不伪造零延迟。
    pub fn age_us(&self, timestamp_100ns: i64) -> Option<u64> {
        let mut ticks = 0;
        // SAFETY: 本地可写 i64；频率在设备初始化时读取。
        unsafe { QueryPerformanceCounter(&mut ticks) }.ok()?;
        let now = i128::from(ticks) * 10_000_000 / i128::from(self.frequency);
        let age = now - i128::from(timestamp_100ns);
        (timestamp_100ns > 0 && age >= 0).then_some((age / 10) as u64)
    }
}

pub enum Notification {
    Frame(SourceId),
    Closed(SourceId),
}

pub struct Session<'a> {
    device: &'a Device,
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    capture: GraphicsCaptureSession,
    size: SizeInt32,
    frame_token: Option<i64>,
    closed_token: Option<i64>,
    captured_frames: u64,
    parked: Option<Lease>,
}

pub struct Frame<'a> {
    pub texture: &'a ID3D11Texture2D,
    pub size: (u32, u32),
    pub timestamp_100ns: i64,
}

struct Lease(Direct3D11CaptureFrame);
impl Drop for Lease {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}

impl<'a> Session<'a> {
    /// 先绑定具体窗口并监听销毁；调用方复核身份后再 start。
    pub fn bind(
        device: &'a Device,
        source: SourceId,
        notify: impl Fn(Notification) + Send + Sync + 'static,
    ) -> Result<Self, PlatformError> {
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(at("IGraphicsCaptureItemInterop"))?;
        // SAFETY: HWND 来自已查询的源。仅创建捕获对象，不取得窗口所有权。
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(source.hwnd as _)) }
            .map_err(at("CreateForWindow"))?;
        let size = item.Size().map_err(at("GraphicsCaptureItem.Size"))?;
        let pool =
            Direct3D11CaptureFramePool::CreateFreeThreaded(&device.bridge, FORMAT, SLOTS, size)
                .map_err(at("CreateFreeThreaded"))?;
        let capture = pool
            .CreateCaptureSession(&item)
            .map_err(at("CreateCaptureSession"))?;
        device.sessions.set(device.sessions.get() + 1);
        let mut session = Self {
            device,
            item,
            pool,
            capture,
            size,
            frame_token: None,
            closed_token: None,
            captured_frames: 0,
            parked: None,
        };
        let notify = Arc::new(notify);
        let closed = notify.clone();
        session.closed_token = Some(
            session
                .item
                .Closed(&TypedEventHandler::new(move |_, _| {
                    closed(Notification::Closed(source));
                    Ok(())
                }))
                .map_err(at("GraphicsCaptureItem.Closed"))?,
        );
        session.frame_token = Some(
            session
                .pool
                .FrameArrived(&TypedEventHandler::new(move |_, _| {
                    notify(Notification::Frame(source));
                    Ok(())
                }))
                .map_err(at("FrameArrived"))?,
        );
        Ok(session)
    }

    pub fn start(&self) -> Result<(), PlatformError> {
        self.capture.StartCapture().map_err(at("StartCapture"))
    }

    /// 交给消费者的最新有效帧，不计跳过的旧帧和触发换池的帧。
    pub fn captured_frames(&self) -> u64 {
        self.captured_frames
    }

    /// 绑定时即由 WGC 给出，后续随帧池重建而变化。不能用屏幕窗口边界代替。
    pub fn size(&self) -> (u32, u32) {
        (
            self.size.Width.max(0) as u32,
            self.size.Height.max(0) as u32,
        )
    }

    /// 每次最多取满一池；旧帧立即归还，不把生产速度变成 UI 线程的循环条件。
    fn acquire(&mut self) -> Result<Option<Lease>, PlatformError> {
        let mut newest = self.parked.take();
        for _ in 0..SLOTS {
            match self.pool.TryGetNextFrame() {
                Ok(f) => newest = Some(Lease(f)),
                // windows-rs 将成功但返回空接口（当前无帧）映射为 Error::empty()。
                Err(e) if e.code().0 == 0 => break,
                Err(e) => return Err(at("TryGetNextFrame")(e)),
            }
        }
        let Some(lease) = newest else { return Ok(None) };
        let size = lease.0.ContentSize().map_err(at("ContentSize"))?;
        if size.Width <= 0 || size.Height <= 0 {
            return Ok(None);
        }
        if size != self.size {
            // 变大时旧纹理不完整，变小时尾部可能未定义。先归还再换池，期间保留 GPU 缓存。
            drop(lease);
            self.pool
                .Recreate(&self.device.bridge, FORMAT, SLOTS, size)
                .map_err(at("FramePool.Recreate"))?;
            self.size = size;
            return Ok(None);
        }
        Ok(Some(lease))
    }

    /// 全部隐藏时不访问纹理。双槽帧池保留最后一张静帧，另一槽继续接收更新。
    pub fn park_latest(&mut self) -> Result<(), PlatformError> {
        self.parked = self.acquire()?;
        Ok(())
    }

    pub fn latest<T>(
        &mut self,
        consume: impl FnOnce(Frame<'_>) -> Result<T, PlatformError>,
    ) -> Result<Option<T>, PlatformError> {
        let Some(lease) = self.acquire()? else {
            return Ok(None);
        };
        let access = lease
            .0
            .Surface()
            .and_then(|s| s.cast::<IDirect3DDxgiInterfaceAccess>())
            .map_err(at("CaptureFrame.Surface"))?;
        // SAFETY: WGC 的 D3D11 表面持有此纹理；回调结束、局部接口释放后才归还帧。
        let texture =
            unsafe { access.GetInterface::<ID3D11Texture2D>() }.map_err(at("GetInterface"))?;
        let frame = Frame {
            texture: &texture,
            size: self.size(),
            timestamp_100ns: lease
                .0
                .SystemRelativeTime()
                .map_err(at("SystemRelativeTime"))?
                .Duration,
        };
        self.captured_frames += 1;
        consume(frame).map(Some)
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        if let Some(token) = self.frame_token.take() {
            let _ = self.pool.RemoveFrameArrived(token);
        }
        if let Some(token) = self.closed_token.take() {
            let _ = self.item.RemoveClosed(token);
        }
        self.parked.take();
        let _ = self.capture.Close();
        let _ = self.pool.Close();
    }
}
