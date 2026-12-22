//! 单源多视图。每个浮窗独立选择代理输入；可选停放属于源，不挂起进程。
use crate::{Failure, managed, parking};
use ghost_capture::{Device, Notification, Session};
use ghost_core::{Detach, Display, Mode, ProcessSession, Rect, SourceId, ViewId};
use ghost_input::{Event, Proxy, Source};
use ghost_protocol::{Error, WindowQuery};
use ghost_render::{SharedFrame, SwapChain};
use ghost_window::{
    CropDraft, CropEditor, PreviewAction, PreviewExit, PreviewInput, PreviewLayout, PreviewLoop,
    PreviewMode, PreviewWindow, QueryError, WindowSnapshot, checked_snapshot, create_composed_view,
    create_view, identity, windows,
};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::BTreeMap, io::Write, rc::Rc, time::Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ViewSpec {
    Full,
    Select,
    Crop(Rect),
}

impl ViewSpec {
    fn draft(self, from_tray: bool) -> CropDraft {
        match self {
            Self::Select if from_tray => CropDraft::from_picker(),
            Self::Select => CropDraft::new(true),
            Self::Full | Self::Crop(_) => CropDraft::new(false),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum Visibility {
    Always,
    Ghost,
}

impl Visibility {
    fn mode(self) -> Mode {
        match self {
            Self::Always => Mode::Always,
            Self::Ghost => Mode::Ghost,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Always => "always",
            Self::Ghost => "ghost",
        }
    }

    fn toggled(self) -> Self {
        match self {
            Self::Always => Self::Ghost,
            Self::Ghost => Self::Always,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(super) enum Renderer {
    Auto,
    Hwnd,
    Dcomp,
}

impl Renderer {
    fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Hwnd => "hwnd",
            Self::Dcomp => "dcomp",
        }
    }
}

struct Presentation {
    requested: Renderer,
    fallback: Option<QueryError>,
    // 仅 auto 的首次合成尝试需要暂缓显示，首批显示或用户操作后锁定。
    tentative: bool,
}

impl Presentation {
    fn new(requested: Renderer) -> Self {
        Self {
            requested,
            fallback: None,
            tentative: requested == Renderer::Auto,
        }
    }

    fn backend(&self) -> Renderer {
        match self.requested {
            Renderer::Auto if self.fallback.is_none() => Renderer::Dcomp,
            Renderer::Auto => Renderer::Hwnd,
            fixed => fixed,
        }
    }

    /// 仅创建和首次提交可进入这里。捕获、缓存、源身份和消息泵错误直接上报。
    fn retry_on_hwnd(
        &mut self,
        error: QueryError,
        check_device: impl FnOnce() -> Result<(), QueryError>,
    ) -> Result<(), QueryError> {
        if !self.tentative {
            return Err(error);
        }
        check_device()?;
        self.fallback = Some(error);
        self.tentative = false;
        Ok(())
    }
}

struct ViewReport {
    id: ViewId,
    hwnd: u64,
    mode: Visibility,
    input_enabled: bool,
    input_errors: u64,
    show_count: u64,
    hide_count: u64,
    source_closed: bool,
    presented_frames: u64,
    first_frame_ms: Option<f64>,
    crop: Option<Rect>,
    effective_crop: Option<Rect>,
}

fn reason(source_closed: bool) -> &'static str {
    if source_closed {
        "source_closed"
    } else {
        "closed"
    }
}

fn region(r: Rect) -> Value {
    json!({"x":r.x, "y":r.y, "width":r.width, "height":r.height})
}

impl ViewReport {
    // effective_crop 只在成功提交后更新。首批可能仍在等别的交换链，显示前不能计时。
    fn mark_revealed(
        &mut self,
        shown: bool,
        opened: Instant,
        started: Instant,
        first: &mut Option<f64>,
        now: impl FnOnce() -> Instant,
    ) {
        if shown && self.show_count == self.hide_count {
            self.show_count += 1;
        }
        if shown && self.first_frame_ms.is_none() && self.effective_crop.is_some() {
            let visible = now();
            self.first_frame_ms = Some(visible.duration_since(opened).as_secs_f64() * 1000.);
            first.get_or_insert_with(|| visible.duration_since(started).as_secs_f64() * 1000.);
        }
    }

    fn json(&self) -> Value {
        json!({
            "view_id": self.id.0,
            "preview_hwnd": self.hwnd,
            "mode": self.mode.name(),
            "input_enabled":self.input_enabled,
            "input_errors":self.input_errors,
            "show_count": self.show_count,
            "hide_count": self.hide_count,
            "reason": reason(self.source_closed),
            "presented_frames": self.presented_frames,
            "first_frame_ms": self.first_frame_ms,
            "crop": self.crop.map(region),
            "effective_crop": self.effective_crop.map(region),
        })
    }
}

pub(super) struct Report {
    presentation: Presentation,
    pub parking: parking::Report,
    source: SourceId,
    views: Vec<ViewReport>,
    duplicate_errors: Vec<Value>,
    pub source_closed: bool,
    pub presented_frames: u64,
    first_frame_ms: Option<f64>,
    capture_sessions: u64,
    captured_frames: u64,
    gpu_cache_updates: u64,
    age_samples: usize,
    age_p95_ms: Option<f64>,
    dispatch_samples: usize,
    dispatch_p95_ms: Option<f64>,
}

impl Report {
    pub fn json(&self) -> Value {
        let first = &self.views[0];
        json!({
            "source_hwnd": self.source.hwnd,
            "parking": self.parking.json(),
            "renderer_requested": self.presentation.requested.name(),
            "renderer": self.presentation.backend().name(),
            "renderer_fallback": self.presentation.fallback,
            "preview_hwnd": first.hwnd,
            "reason": reason(self.source_closed),
            "presented_frames": self.presented_frames,
            "first_frame_ms": self.first_frame_ms,
            "frame_age_samples": self.age_samples,
            "frame_age_p95_ms": self.age_p95_ms,
            "crop": first.crop.map(region),
            "effective_crop": first.effective_crop.map(region),
            "capture_sessions": self.capture_sessions,
            "captured_frames": self.captured_frames,
            "gpu_cache_updates": self.gpu_cache_updates,
            "dispatch_samples": self.dispatch_samples,
            "dispatch_p95_ms": self.dispatch_p95_ms,
            "duplicate_errors": self.duplicate_errors,
            "views": self.views.iter().map(ViewReport::json).collect::<Vec<_>>(),
        })
    }
}

/// 最近 16K 个有效样本的精确最近秩 P95；只在退出时选取分位数。
#[derive(Default)]
struct Samples {
    values: Vec<u64>,
    next: usize,
}
impl Samples {
    const LIMIT: usize = 16_384;
    fn new() -> Self {
        Self {
            values: Vec::with_capacity(Self::LIMIT),
            next: 0,
        }
    }
    fn record(&mut self, us: u64) {
        if self.values.len() < Self::LIMIT {
            self.values.push(us);
        } else {
            self.values[self.next] = us;
            self.next = (self.next + 1) % Self::LIMIT;
        }
    }
    fn p95_ms(mut self) -> Option<f64> {
        let rank = (self.values.len() * 95).div_ceil(100).checked_sub(1)?;
        let (_, sample, _) = self.values.select_nth_unstable(rank);
        Some(*sample as f64 / 1000.)
    }
}

fn verify(window: &WindowSnapshot) -> Result<(), Failure> {
    if !window.visible || window.minimized || window.cloaked == Some(true) {
        return Err(Failure::new("not_visible", "请先显示并还原源窗口"));
    }
    Ok(())
}

/// 仅在输入或布局计算期间借用；ShowWindow / Present 等可重入调用不持有借用。
struct Editors {
    process: ProcessSession,
    by_hwnd: BTreeMap<u64, (ViewId, CropDraft)>,
    proxies: BTreeMap<u64, Rc<Proxy>>,
}

impl Editors {
    fn editor(&mut self, hwnd: u64) -> Option<CropEditor<'_>> {
        let (id, draft) = self.by_hwnd.get(&hwnd)?;
        let crop = &mut self.process.view_mut(*id)?.config.crop;
        Some(draft.bind(crop))
    }

    fn invalidate_mappings(&self) {
        for (_, draft) in self.by_hwnd.values() {
            draft.invalidate_mapping();
        }
    }

    fn input(&mut self, hwnd: u64, event: PreviewInput) -> PreviewMode {
        self.editor(hwnd)
            .map_or(PreviewMode::Normal, |e| e.input(event))
    }

    fn sense(
        &mut self,
        hwnd: u64,
        (x, y): (i32, i32),
        bounds: Option<Rect>,
        interacting: u64,
        now: Instant,
    ) -> Display {
        let (id, draft) = self.by_hwnd.get(&hwnd).unwrap();
        let model = self.process.view_mut(*id).unwrap();
        if let Some(bounds) = bounds {
            model.config.bounds = bounds;
        }
        let editing = draft
            .bind(&mut model.config.crop)
            .input(PreviewInput::Query)
            != PreviewMode::Normal;
        model.sense(
            ghost_sensor::contains(model.config.bounds, x, y),
            editing || interacting == hwnd || self.proxies.get(&hwnd).is_some_and(|p| p.dragging()),
            now,
        )
    }

    fn detach(&mut self, hwnd: u64, id: ViewId) -> Detach {
        self.by_hwnd.remove(&hwnd);
        self.proxies.remove(&hwnd);
        self.process.detach(id)
    }

    fn committed(&mut self, id: ViewId) -> Option<Rect> {
        self.process.view_mut(id).unwrap().config.crop
    }
}

// 全隐藏时共享纹理不再更新。复制也要在加入新视图前判断是否从帧池恢复。
fn all_hidden(displays: impl IntoIterator<Item = Display>) -> bool {
    displays.into_iter().all(|d| d == Display::Hidden)
}

struct View<'a> {
    id: ViewId,
    display: Display,
    renderer: SwapChain<'a>,
    proxy: Rc<Proxy>,
    window: PreviewWindow,
    opened: Instant,
}

impl View<'_> {
    fn index(&self) -> usize {
        self.id.0 as usize - 1
    }
}

struct Preview<'a> {
    // 即使提前报错，也先解绑 WGC、关闭帧池，再释放每个交换链和 HWND。
    capture: Session<'a>,
    views: Vec<View<'a>>,
    frame: Rc<SharedFrame<'a>>,
    presentation: Presentation,
    specs: &'a [ViewSpec],
    initial_mode: Visibility,
    initial_input: bool,
    from_tray: bool,
    target: Rc<Source>,
    device: &'a Device,
    pump: &'a PreviewLoop,
    editors: &'a RefCell<Editors>,
    layout: PreviewLayout,
    source: SourceId,
    image_size: (u32, u32),
    ready: bool,
    started: Instant,
    presented_frames: u64,
    first_frame_ms: Option<f64>,
    ages: Samples,
    dispatch: Samples,
    reports: Vec<ViewReport>,
    duplicate_errors: Vec<Value>,
    json: bool,
}

impl<'a> Preview<'a> {
    fn create_views(&mut self) -> Result<(), QueryError> {
        // 只有 Preview 和它的交换链持有此 Rc；初始化和整批撤销后均无活跃链。
        Rc::get_mut(&mut self.frame)
            .unwrap()
            .set_composition(self.presentation.backend() == Renderer::Dcomp)?;
        for &spec in self.specs {
            self.add(spec, self.initial_mode, self.initial_input, self.started)?;
        }
        Ok(())
    }

    fn fallback(&mut self, error: QueryError) -> Result<(), QueryError> {
        self.presentation
            .retry_on_hwnd(error, || self.frame.check_device())?;
        {
            let mut editors = self.editors.borrow_mut();
            for view in &self.views {
                editors.detach(view.window.hwnd(), view.id);
            }
        }
        // 先释放整批合成树、链和特殊样式的 HWND；保留消息泵、WGC 和已复制的源帧。
        self.views.clear();
        self.reports.clear();
        self.first_frame_ms = None;
        self.create_views()
    }

    fn add(
        &mut self,
        spec: ViewSpec,
        mode: Visibility,
        input_enabled: bool,
        opened: Instant,
    ) -> Result<(), QueryError> {
        let occupied = self
            .views
            .iter()
            .map(|v| v.window.bounds())
            .collect::<Result<Vec<_>, _>>()?;
        let mut config = self.layout.next(&occupied);
        config.mode = mode.mode();
        if let ViewSpec::Crop(crop) = spec {
            config.crop = Some(crop);
        }
        let window = if self.frame.uses_composition() {
            create_composed_view(self.pump, config.bounds)?
        } else {
            create_view(self.pump, config.bounds)?
        };
        window.check_ghost(mode == Visibility::Ghost);
        let hwnd = window.hwnd();
        let renderer = SwapChain::shared(&self.frame, hwnd)?;
        // ID 由历史记录分配，关闭后不复用；不把可复用的 HWND 当作视图身份。
        let id = ViewId(self.reports.len() as u64 + 1);
        let mut editors = self.editors.borrow_mut();
        editors
            .process
            .attach(self.source, id, config)
            .map_err(|_| QueryError {
                operation: "ProcessSession.attach",
                code: 87,
            })?;
        editors
            .by_hwnd
            .insert(hwnd, (id, spec.draft(self.from_tray)));
        let proxy = Rc::new(Proxy::new(self.target.clone(), input_enabled));
        editors.proxies.insert(hwnd, proxy.clone());
        self.reports.push(ViewReport {
            id,
            hwnd,
            mode,
            input_enabled,
            input_errors: 0,
            show_count: 0,
            hide_count: 0,
            source_closed: false,
            presented_frames: 0,
            first_frame_ms: None,
            crop: config.crop,
            effective_crop: None,
        });
        self.views.push(View {
            id,
            display: Display::Live,
            window,
            proxy,
            renderer,
            opened,
        });
        Ok(())
    }

    fn watch_pointer(&self) -> Result<(), QueryError> {
        self.pump.watch_pointer(
            self.views
                .iter()
                .any(|v| self.reports[v.index()].mode == Visibility::Ghost),
        )
    }

    fn toggle(&mut self, hwnd: u64) -> Result<(), QueryError> {
        let Some(view) = self.views.iter_mut().find(|v| v.window.hwnd() == hwnd) else {
            return Ok(());
        };
        self.presentation.tentative = false;
        let report = &mut self.reports[view.index()];
        report.mode = report.mode.toggled();
        {
            let mut editors = self.editors.borrow_mut();
            let model = editors.process.view_mut(view.id).unwrap();
            model.config.mode = report.mode.mode();
            view.display = model.sense(true, false, Instant::now());
        }
        view.window.check_ghost(report.mode == Visibility::Ghost);
        let reveal = report.show_count > 0 && report.show_count == report.hide_count;
        self.watch_pointer()?;
        if reveal {
            self.draw(true)?;
        }
        Ok(())
    }

    fn sample(
        &mut self,
        (x, y): (i32, i32),
        interacting: u64,
        layout_changed: bool,
    ) -> Result<(), QueryError> {
        let now = Instant::now();
        let mut resume = false;
        for view in &mut self.views {
            let report = &mut self.reports[view.index()];
            if report.mode != Visibility::Ghost || report.show_count == 0 {
                continue;
            }
            // 只在布局变化后读取实际物理矩形，不能用客户区 DIP 或源选区替代。
            let bounds = if layout_changed {
                let r = view.window.bounds()?;
                Rect::new(
                    r.left,
                    r.top,
                    r.right.abs_diff(r.left),
                    r.bottom.abs_diff(r.top),
                )
            } else {
                None
            };
            let display =
                self.editors
                    .borrow_mut()
                    .sense(report.hwnd, (x, y), bounds, interacting, now);
            if view.display == display {
                continue;
            }
            view.display = display;
            if display == Display::Hidden {
                if view.window.hide() {
                    report.hide_count += 1;
                }
                view.renderer.invalidate();
            } else {
                resume = true;
            }
        }
        // 所有命中共享一次恢复；即使静止且没有新通知，也先取待用帧或重绘共享缓存。
        if resume {
            self.draw(true)?;
        }
        Ok(())
    }

    fn duplicate(&mut self, id: ViewId, mode: Visibility, input: bool) -> Result<(), QueryError> {
        let crop = self.editors.borrow_mut().committed(id);
        let index = self.views.len();
        let resume = all_hidden(self.views.iter().map(|v| v.display));
        self.add(
            crop.map_or(ViewSpec::Full, ViewSpec::Crop),
            mode,
            input,
            Instant::now(),
        )?;
        // 静帧也立即显示。新链第一次 ResizeBuffers / Present 失败只回滚这次创建。
        let result = if resume {
            // 唯一可见的是副本；复用正常恢复路径，按源帧统计最新一次捕获与呈现。
            self.draw(true)
        } else {
            self.draw_view(index, false).map(|_| ())
        };
        if let Err(error) = result {
            let view = self.views.pop().unwrap();
            self.reports.pop();
            self.editors
                .borrow_mut()
                .detach(view.window.hwnd(), view.id);
            return Err(error);
        }
        Ok(())
    }

    fn action(&mut self, action: PreviewAction) -> Result<bool, QueryError> {
        match action {
            PreviewAction::Management => unreachable!("由源会话处理"),
            PreviewAction::Sample {
                point,
                interacting,
                layout_changed,
            } => self.sample(point, interacting, layout_changed)?,
            PreviewAction::ToggleGhost(hwnd) => self.toggle(hwnd)?,
            PreviewAction::Draw { frame_pending } => self.draw(frame_pending)?,
            PreviewAction::Duplicate(hwnd) => {
                self.presentation.tentative = false;
                let origin = self
                    .views
                    .iter()
                    .find(|v| v.window.hwnd() == hwnd)
                    .map(|v| (v.id, self.reports[v.index()].mode, v.proxy.enabled()));
                if let Some((id, mode, input)) = origin
                    && let Err(error) = self.duplicate(id, mode, input)
                {
                    // 共享设备失效才结束整个会话，普通资源不足可以重试。
                    self.frame.check_device()?;
                    self.pump.warn();
                    let diagnostic = json!({
                        "error":"duplicate_failed", "view_id":id.0, "preview_hwnd":hwnd,
                        "message":"无法复制视图", "detail":error,
                    });
                    let mut stderr = std::io::stderr().lock();
                    if self.json {
                        let _ = writeln!(stderr, "{diagnostic}");
                    } else {
                        let _ = writeln!(
                            stderr,
                            "无法复制视图：{} ({:#X})",
                            error.operation, error.code
                        );
                    }
                    self.duplicate_errors.push(diagnostic);
                }
            }
            PreviewAction::Close(hwnd) => {
                self.presentation.tentative = false;
                if let Some(index) = self.views.iter().position(|v| v.window.hwnd() == hwnd) {
                    let v = &self.views[index];
                    v.window.invalidate_input();
                    self.reports[v.index()].input_enabled = v.proxy.enabled();
                    self.reports[v.index()].input_errors = v.proxy.errors();
                    let mut editors = self.editors.borrow_mut();
                    self.reports[v.index()].crop = editors.committed(v.id);
                    let last = editors.detach(hwnd, v.id) == Detach::LastView(self.source);
                    drop(editors);
                    if last {
                        // 留住最后一个交换链和窗口，直到会话先行关闭。
                        return Ok(true);
                    }
                    self.views.remove(index);
                    self.watch_pointer()?;
                }
            }
        }
        Ok(false)
    }

    fn draw(&mut self, frame_pending: bool) -> Result<(), QueryError> {
        let hidden = all_hidden(self.views.iter().map(|v| v.display));
        let begin = Instant::now();
        let mut timestamp = None;
        if frame_pending {
            let previous = self.capture.size();
            if hidden {
                self.capture.park_latest()?;
            } else {
                timestamp = self.capture.latest(|frame| {
                    let timestamp = frame.timestamp_100ns;
                    self.image_size = frame.size;
                    self.frame.cache(frame)?;
                    Ok(timestamp)
                })?;
            }
            if self.capture.size() != previous {
                // 隐藏视图不会走布局，必须同时撤销命中，防止 A → B → A 复用旧映射。
                self.ready = false;
                self.editors.borrow().invalidate_mappings();
                for view in &self.views {
                    view.window.invalidate_input();
                }
            } else if timestamp.is_some() {
                self.ready = true;
            }
        }
        if hidden {
            return Ok(());
        }
        let fresh = timestamp.is_some();
        let presented = match self.draw_batch(fresh) {
            Ok(presented) => presented,
            Err(error) => {
                self.fallback(error)?;
                // 复用这一帧，不等静止源再唤醒，也不重复计数捕获/缓存。
                self.draw_batch(fresh)?
            }
        };
        if let Some(time) = timestamp {
            self.dispatch.record(begin.elapsed().as_micros() as u64);
            if presented {
                self.presented_frames += 1;
                if let Some(age) = self.device.age_us(time) {
                    self.ages.record(age);
                }
            }
        }
        Ok(())
    }

    fn draw_batch(&mut self, fresh: bool) -> Result<bool, QueryError> {
        let mut presented = false;
        for index in 0..self.views.len() {
            presented |= self.draw_view(index, fresh)?;
        }
        if self.presentation.tentative {
            for index in 0..self.views.len() {
                if self.reveal(index) {
                    self.presentation.tentative = false;
                }
            }
        }
        Ok(presented)
    }

    fn reveal(&mut self, index: usize) -> bool {
        let view = &self.views[index];
        let shown = view.window.reveal();
        let report = &mut self.reports[view.index()];
        if shown && report.show_count == 0 {
            self.editors
                .borrow_mut()
                .process
                .view_mut(view.id)
                .unwrap()
                .first_shown(Instant::now());
        }
        report.mark_revealed(
            shown,
            view.opened,
            self.started,
            &mut self.first_frame_ms,
            Instant::now,
        );
        shown
    }

    fn draw_view(&mut self, index: usize, fresh: bool) -> Result<bool, QueryError> {
        let v = &mut self.views[index];
        if v.display == Display::Hidden {
            return Ok(false);
        }
        let mut presented = false;
        let report = &mut self.reports[v.index()];
        v.window.prepare_draw(|size| {
            let (viewport, outline) = {
                let mut editors = self.editors.borrow_mut();
                let editor = editors.editor(report.hwnd).unwrap();
                if self.ready {
                    editor.layout(self.image_size, size)
                } else {
                    editor.cached_layout(self.image_size, size, self.capture.size())
                }
            };
            let hit = viewport.filter(|_| self.ready && outline.is_none());
            if let Some(vp) = hit
                && v.proxy.needs_layout(self.image_size, size, vp)
            {
                v.window.invalidate_input();
                // 同一布局也可能经过换池或快速取消框选；必须有一次成功提交才能恢复命中。
                v.renderer.invalidate();
            }
            let revision = v.proxy.revision();
            let drawn = v.renderer.present_view(size, fresh, viewport, outline)?;
            if drawn && let Some(vp) = hit {
                v.proxy.presented(revision, self.image_size, size, vp);
            }
            if drawn {
                report.effective_crop = viewport.map(|vp| vp.source);
                if fresh && viewport.is_some() {
                    report.presented_frames += 1;
                    presented = true;
                }
            }
            Ok(drawn)
        })?;
        if !self.presentation.tentative {
            self.reveal(index);
        }

        Ok(presented)
    }

    fn finish(
        mut self,
        end: Result<PreviewExit, QueryError>,
        parking: parking::Report,
    ) -> Result<Report, Failure> {
        let source_closed = match end {
            Ok(PreviewExit::Closed) => false,
            Ok(PreviewExit::SourceClosed) => true,
            Ok(PreviewExit::FirstFrameTimeout) => {
                return Err(Failure::new(
                    "first_frame_timeout",
                    "10 秒内未收到可呈现的首帧",
                ));
            }
            Err(error) => {
                let mut failure = Failure::from(error);
                failure.parking = Some(parking);
                return Err(failure);
            }
        };
        let mut editors = self.editors.borrow_mut();
        for v in &self.views {
            if let Some(view) = editors.process.view_mut(v.id) {
                let report = &mut self.reports[v.index()];
                report.input_enabled = v.proxy.enabled();
                report.input_errors = v.proxy.errors();
                report.crop = view.config.crop;
                report.source_closed = source_closed;
            }
        }
        if source_closed {
            editors.process.source_destroyed(self.source);
        } else {
            // WM_QUIT 也能正常结束未通过 Close 指令关闭的视图。
            for v in &self.views {
                editors.process.detach(v.id);
            }
        }
        drop(editors);
        Ok(Report {
            presentation: self.presentation,
            parking,
            source: self.source,
            source_closed,
            views: self.reports,
            duplicate_errors: self.duplicate_errors,
            presented_frames: self.presented_frames,
            first_frame_ms: self.first_frame_ms,
            capture_sessions: self.device.capture_sessions(),
            captured_frames: self.capture.captured_frames(),
            gpu_cache_updates: self.frame.updates(),
            age_samples: self.ages.values.len(),
            age_p95_ms: self.ages.p95_ms(),
            dispatch_samples: self.dispatch.values.len(),
            dispatch_p95_ms: self.dispatch.p95_ms(),
        })
    }
}

pub(super) struct Options {
    pub tray_source: Option<ghost::Binding>,
    pub renderer: Renderer,
    pub mode: Visibility,
    pub input: bool,
    pub park: bool,
    pub json: bool,
}

pub(super) fn run(hwnd: u64, specs: &[ViewSpec], options: Options) -> Result<Report, Failure> {
    let started = Instant::now();
    let missing = || Failure::new("missing", "找不到指定的顶层窗口");
    let denied = || Failure::new("access_denied", "无法核验源窗口进程身份");
    let unsupported = || Failure::new("unsupported", "当前环境不支持此窗口的实时捕获");
    if options.tray_source.is_some() {
        ghost_win32::verify_tray_parent()?;
    }
    let original = windows(&WindowQuery {
        hwnd: Some(hwnd),
        ..Default::default()
    })?
    .pop()
    .ok_or_else(missing)?;
    let owner = identity(&original).ok_or_else(denied)?;
    if options
        .tray_source
        .as_ref()
        .is_some_and(|binding| !binding.matches(&original))
    {
        return Err(missing());
    }
    verify(&original)?;
    // 每次调用只有一次接管；ID 仅在这个主事件循环内有效，退出即销毁。
    let source = SourceId {
        hwnd,
        generation: options.tray_source.as_ref().map_or(1, |s| s.id),
    };
    let layout = PreviewLayout::new(&original)?;
    let device = Device::new()?;
    if !device.capture_supported()? {
        return Err(unsupported());
    }
    let pump = PreviewLoop::new()?;
    let mut leases = managed::Leases::new(
        &original,
        source,
        &pump,
        options.park,
        options.tray_source.is_some(),
    )?;
    let wake = pump.wake();
    let capture = Session::bind(&device, source, move |event| match event {
        Notification::Frame(id) if id == source => wake.frame(),
        Notification::Closed(id) if id == source => wake.source_closed(),
        _ => {}
    })?;
    let image_size = capture.size();
    for spec in specs {
        if let ViewSpec::Crop(r) = spec
            && r.clipped(image_size) != Some(*r)
        {
            return Err(Failure::new("invalid_region", "裁剪区域超出源纹理范围"));
        }
    }
    let editors = RefCell::new(Editors {
        process: ProcessSession::new(owner),
        by_hwnd: BTreeMap::new(),
        proxies: BTreeMap::new(),
    });
    let mut preview = Preview {
        capture,
        views: Vec::with_capacity(specs.len()),
        frame: SharedFrame::new(&device)?,
        presentation: Presentation::new(options.renderer),
        specs,
        initial_mode: options.mode,
        initial_input: options.input,
        from_tray: options.tray_source.is_some(),
        target: Rc::new(Source::new(&original)),
        device: &device,
        pump: &pump,
        editors: &editors,
        layout,
        source,
        image_size,
        ready: false,
        started,
        presented_frames: 0,
        first_frame_ms: None,
        ages: Samples::new(),
        dispatch: Samples::new(),
        reports: Vec::with_capacity(specs.len()),
        duplicate_errors: Vec::new(),
        json: options.json,
    };
    if let Err(error) = preview.create_views() {
        preview.fallback(error).map_err(|e| {
            let mut failure = Failure::from(e);
            if options.renderer == Renderer::Dcomp {
                failure.message = "DirectComposition 初始化失败，可改用 --renderer hwnd";
            }
            failure
        })?;
    }
    let current = checked_snapshot(hwnd, owner).map_err(|e| match e {
        Error::Missing => missing(),
        Error::AccessDenied => denied(),
        _ => unsupported(),
    })?;
    if current.thread_id != original.thread_id || current.class != original.class {
        return Err(missing());
    }
    verify(&current)?;
    preview.watch_pointer()?;
    preview.capture.start()?;
    let mut activate = preview.from_tray;
    let end = pump.run_with_proxy(
        &|hwnd, event| editors.borrow_mut().input(hwnd, event),
        &|hwnd, event| {
            let proxy = editors.borrow().proxies.get(&hwnd).cloned();
            proxy.map_or_else(Default::default, |proxy| proxy.input(event))
        },
        |action| {
            if action == PreviewAction::Management {
                let visible = preview.ready
                    && preview.views.iter().any(|v| {
                        v.display != Display::Hidden
                            && preview.reports[v.index()].effective_crop.is_some()
                    });
                leases.manage(visible, preview.presented_frames, &preview.target, || {
                    for v in &preview.views {
                        v.window.cancel_input();
                    }
                });
                return Ok(false);
            }
            let done = preview.action(action)?;
            if activate && !done && preview.first_frame_ms.is_some() {
                activate = false;
                preview.views[0].window.activate();
            }
            // 完成整批呈现和可能的后端回退后，才允许原窗口离开桌面。
            leases.after_action(
                !done && preview.ready && preview.first_frame_ms.is_some(),
                preview.presented_frames,
                &preview.target,
            )?;
            Ok(done)
        },
    );
    // 提前报错、WM_QUIT 和源关闭也必须配对结束操作；先结束输入再释放窗口。
    for v in &preview.views {
        v.proxy.input(Event::Invalidate);
    }
    // 不在恢复前传播消息循环错误：渲染失败也要主动交还源窗口。
    let status = leases.finish()?;
    preview.finish(end, status)
}

#[test]
fn first_frame_waits_for_reveal_excludes_black_and_accepts_a_cached_copy() {
    let start = Instant::now();
    let at = |ms| start + std::time::Duration::from_millis(ms);
    let mut first = None;
    let mut view = ViewReport {
        id: ViewId(1),
        hwnd: 1,
        mode: Visibility::Ghost,
        input_enabled: true,
        input_errors: 0,
        show_count: 0,
        hide_count: 0,
        source_closed: false,
        presented_frames: 0,
        first_frame_ms: None,
        crop: None,
        effective_crop: None,
    };
    view.mark_revealed(true, start, start, &mut first, || unreachable!("清黑"));
    view.effective_crop = Rect::new(0, 0, 10, 10);
    view.mark_revealed(false, start, start, &mut first, || {
        unreachable!("仍在等待其余交换链")
    });
    assert_eq!((view.first_frame_ms, first), (None, None));
    view.mark_revealed(true, start, start, &mut first, || at(125));
    assert_eq!((view.first_frame_ms, first), (Some(125.), Some(125.)));
    view.mark_revealed(true, start, start, &mut first, || {
        unreachable!("重画不重新计时")
    });
    assert_eq!(view.show_count, 1);
    view.hide_count += 1;
    view.mark_revealed(true, start, start, &mut first, || unreachable!());
    assert_eq!(view.json()["mode"], "ghost");
    assert_eq!(view.json()["input_enabled"], true);
    assert_eq!(view.json()["hide_count"], 1);
    assert_eq!(view.json()["show_count"], 2);
    let mut copy = ViewReport {
        show_count: 0,
        hide_count: 0,
        id: ViewId(2),
        hwnd: 2,
        first_frame_ms: None,
        ..view
    };
    copy.mark_revealed(true, at(200), start, &mut first, || at(208));
    assert_eq!(copy.presented_frames, 0);
    assert_eq!((copy.first_frame_ms, first), (Some(8.), Some(125.)));
}

#[test]
fn auto_retries_only_before_reveal_and_keeps_the_original_diagnostic() {
    use Renderer::*;
    for operation in [
        "DCompositionCreateDevice",
        "CreateWindowExW",
        "CreateSwapChainForComposition",
        "DirectComposition.Commit",
        "DirectComposition.Present",
    ] {
        let fault = QueryError {
            operation,
            code: 0x80004005,
        };
        let mut path = Presentation::new(Auto);
        assert_eq!(path.backend(), Dcomp);
        path.retry_on_hwnd(fault, || Ok(())).unwrap();
        assert_eq!(path.backend(), Hwnd);
        let second = QueryError {
            operation: "D3D11.Preview",
            code: 5,
        };
        assert_eq!(path.retry_on_hwnd(second, || unreachable!()), Err(second));
        assert_eq!(path.fallback, Some(fault));
        assert_eq!(
            json!(path.fallback),
            json!({"operation":operation, "code":0x80004005u32})
        );
    }
}

#[test]
fn device_loss_explicit_backends_and_live_windows_never_switch() {
    use Renderer::*;
    let fault = QueryError {
        operation: "DirectComposition.Present",
        code: 0x887A0005,
    };
    let lost = QueryError {
        operation: "GetDeviceRemovedReason",
        code: 0x887A0006,
    };
    let mut path = Presentation::new(Auto);
    assert_eq!(path.retry_on_hwnd(fault, || Err(lost)), Err(lost));
    path.tentative = false;
    for mut path in [path, Presentation::new(Dcomp), Presentation::new(Hwnd)] {
        let original = path.backend();
        assert_eq!(path.retry_on_hwnd(fault, || unreachable!()), Err(fault));
        assert_eq!(path.backend(), original);
        assert_eq!(path.fallback, None);
    }
}

#[test]
fn ages_distinguish_missing_samples_and_keep_only_the_bounded_tail() {
    assert_eq!(Samples::new().p95_ms(), None);
    let mut ages = Samples::new();
    for us in (1..=20).rev() {
        ages.record(us);
    }
    assert_eq!(ages.p95_ms(), Some(0.019));
    let mut ages = Samples::new();
    for _ in 0..Samples::LIMIT {
        ages.record(2000);
    }
    for _ in 0..Samples::LIMIT {
        ages.record(0);
    }
    assert_eq!(ages.values.len(), Samples::LIMIT);
    assert_eq!(ages.p95_ms(), Some(0.));
}

#[test]
fn only_tray_selection_survives_focus_handoff_before_the_first_press() {
    use PreviewInput::*;
    let mut crop = None;
    let size = (640, 360);
    let draft = ViewSpec::Select.draft(true);
    let editor = draft.bind(&mut crop);
    editor.layout(size, size);
    // 选择器收起和预览激活时可能连续失焦，随后用户移动或缩放浮窗。
    assert_eq!(editor.input(Interrupted), PreviewMode::Picking);
    assert_eq!(editor.input(Resize((320, 180))), PreviewMode::Picking);
    assert_eq!(editor.input(Interrupted), PreviewMode::Picking);
    assert_eq!(editor.input(Press((30, 20))), PreviewMode::Dragging);
    assert_eq!(editor.input(Release((70, 40))), PreviewMode::Normal);
    assert_eq!(crop, Rect::new(60, 40, 80, 40));

    let mut crop = None;
    let cli = ViewSpec::Select.draft(false);
    assert_eq!(cli.bind(&mut crop).input(Interrupted), PreviewMode::Normal);
    let full = ViewSpec::Full.draft(true);
    assert_eq!(full.bind(&mut crop).input(Query), PreviewMode::Normal);
}

#[test]
fn interleaved_edits_keep_committed_crops_when_the_first_view_closes() {
    use PreviewInput::*;
    use ghost_core::{Mode, ProcessKey, ViewConfig};
    let source = SourceId {
        hwnd: 42,
        generation: 1,
    };
    let config = ViewConfig {
        crop: Rect::new(8, 4, 16, 12),
        bounds: Rect::new(0, 0, 640, 360).unwrap(),
        mode: Mode::Always,
        delay: std::time::Duration::ZERO,
        click_through: false,
        topmost: true,
    };
    let mut editors = Editors {
        process: ProcessSession::new(ProcessKey {
            pid: 7,
            created_at: 12,
        }),
        by_hwnd: BTreeMap::new(),
        proxies: BTreeMap::new(),
    };
    for (hwnd, id) in [(111, ViewId(1)), (222, ViewId(2))] {
        editors.process.attach(source, id, config).unwrap();
        editors.by_hwnd.insert(hwnd, (id, CropDraft::new(false)));
        editors.editor(hwnd).unwrap().layout((640, 360), (640, 360));
    }
    editors.input(222, Begin);
    editors.input(222, Press((50, 50)));
    editors.input(222, Motion((150, 150)));
    assert_eq!(editors.committed(ViewId(2)), config.crop);
    editors.input(111, Reset);
    assert_eq!(editors.committed(ViewId(1)), None);
    // 模拟新交换链首帧失败：撤回新 ID，不触碰已有视图或进行中的拖动。
    editors.process.attach(source, ViewId(3), config).unwrap();
    editors
        .by_hwnd
        .insert(333, (ViewId(3), CropDraft::new(false)));
    assert_eq!(editors.detach(333, ViewId(3)), Detach::ViewOnly);
    assert!(editors.editor(333).is_none());
    assert!(editors.process.view_mut(ViewId(3)).is_none());
    assert_eq!(editors.detach(111, ViewId(1)), Detach::ViewOnly);
    assert_eq!(editors.input(222, Query), PreviewMode::Dragging);
    editors.input(222, Release((150, 150)));
    assert_eq!(editors.committed(ViewId(2)), Rect::new(50, 50, 100, 100));
}

#[cfg(test)]
fn ghost_pair() -> Editors {
    use ghost_core::{ProcessKey, ViewConfig};
    let source = SourceId {
        hwnd: 42,
        generation: 1,
    };
    let mut editors = Editors {
        process: ProcessSession::new(ProcessKey {
            pid: 7,
            created_at: 12,
        }),
        by_hwnd: BTreeMap::new(),
        proxies: BTreeMap::new(),
    };
    for (hwnd, x) in [(1, -100), (2, 0)] {
        let config = ViewConfig {
            crop: None,
            mode: Mode::Ghost,
            bounds: Rect::new(x, -100, 100, 100).unwrap(),
            delay: std::time::Duration::ZERO,
            click_through: false,
            topmost: true,
        };
        editors
            .process
            .attach(source, ViewId(hwnd), config)
            .unwrap();
        editors
            .by_hwnd
            .insert(hwnd, (ViewId(hwnd), CropDraft::new(false)));
    }
    editors
}

#[test]
fn hidden_views_skip_layout_but_not_pool_invalidation() {
    use PreviewInput::*;
    let mut editors = ghost_pair();
    let a = (640, 360);
    let b = (320, 240);
    for hwnd in [1, 2] {
        editors.editor(hwnd).unwrap().layout(a, a);
    }
    // 1 隐藏、2 可见，换到 B 时只有 2 重绘；再全部隐藏并换回 A。
    editors.invalidate_mappings();
    editors.editor(2).unwrap().cached_layout(a, a, b);
    editors.invalidate_mappings();
    for hwnd in [1, 2] {
        editors.editor(hwnd).unwrap().cached_layout(a, a, a);
        editors.input(hwnd, Begin);
        assert_eq!(editors.input(hwnd, Press((50, 50))), PreviewMode::Picking);
        editors.editor(hwnd).unwrap().layout(a, a);
        assert_eq!(editors.input(hwnd, Press((50, 50))), PreviewMode::Dragging);
    }
}

#[test]
fn only_a_copy_resuming_a_hidden_group_needs_the_latest_frame() {
    use Display::*;
    let mut group = vec![Hidden, Hidden];
    assert!(all_hidden(group.iter().copied()));
    group.push(Live);
    assert!(!all_hidden(group.iter().copied()));
    group.pop(); // 副本创建失败回滚，重试仍需从帧池恢复。
    assert!(all_hidden(group.iter().copied()));
    assert!(!all_hidden([Live, Hidden]));
    assert!(!all_hidden([Live]));
}

#[test]
fn shared_cursor_tracks_each_views_bounds_and_interaction_lock() {
    let mut editors = ghost_pair();
    let now = Instant::now();
    let left = (-1, -1);
    let right = (0, -1);
    assert_eq!(editors.sense(1, left, None, 0, now), Display::Live);
    assert_eq!(editors.sense(2, left, None, 0, now), Display::Hidden);
    assert_eq!(editors.sense(1, right, None, 0, now), Display::Hidden);
    assert_eq!(editors.sense(2, right, None, 0, now), Display::Live);
    editors.input(2, PreviewInput::Begin);
    assert_eq!(editors.sense(2, left, None, 0, now), Display::Live);
    editors.input(2, PreviewInput::Cancel);
    assert_eq!(editors.sense(2, left, None, 1, now), Display::Hidden);
    assert_eq!(editors.sense(2, left, None, 2, now), Display::Live);
    let moved = Rect::new(-10, -10, 10, 10);
    assert_eq!(editors.sense(2, left, moved, 0, now), Display::Live);
    assert_eq!(editors.sense(2, right, None, 0, now), Display::Hidden);
}
