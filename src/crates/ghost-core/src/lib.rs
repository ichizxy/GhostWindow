//! 纯领域模型。时间由调用方传入；模型只决定目标状态，不执行系统调用。
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

mod viewport;
pub use viewport::Viewport;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ProcessKey {
    pub pid: u32,
    /// Windows FILETIME，避免把复用的 PID 认作原进程。
    pub created_at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceId {
    pub hwnd: u64,
    /// 每次重新接管分配新代次，拒绝迟到的销毁事件。
    pub generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViewId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: std::num::NonZeroU32,
    pub height: std::num::NonZeroU32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Always,
    Ghost,
    Freeze,
    Still,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    Live,
    Hidden,
    Cached,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewConfig {
    /// None 表示跟随整个源窗口。局部裁剪使用源纹理物理像素。
    pub crop: Option<Rect>,
    /// 虚拟桌面物理像素，允许副屏负坐标。
    pub bounds: Rect,
    pub mode: Mode,
    pub delay: Duration,
    pub click_through: bool,
    pub topmost: bool,
}

#[derive(Debug)]
pub struct GhostView {
    pub config: ViewConfig,
    left_at: Option<Instant>,
    discover_until: Option<Instant>,
}

impl GhostView {
    /// 新建浮窗先展示位置；一旦用户移入或开始交互，首次离开就应立即隐藏。
    pub fn first_shown(&mut self, now: Instant) {
        if self.config.mode == Mode::Ghost {
            self.discover_until = Some(now + Duration::from_secs(1));
        }
    }

    pub fn sense(&mut self, hit: bool, interacting: bool, now: Instant) -> Display {
        if hit || interacting || self.config.mode != Mode::Ghost {
            self.discover_until = None;
        }
        let discovering = self.discover_until.is_some_and(|end| now < end);
        self.set_active(hit || interacting || discovering, now);
        self.display()
    }

    /// inside 包含拖动或输入期间的交互锁定。重复移出不重置计时。
    pub fn set_active(&mut self, inside: bool, now: Instant) {
        if inside {
            self.left_at = None;
        } else {
            self.left_at.get_or_insert(now);
        }
    }

    pub fn display(&self) -> Display {
        match (self.left_at, self.config.mode) {
            (None, _) | (_, Mode::Always) => Display::Live,
            (_, Mode::Still) => Display::Cached,
            _ => Display::Hidden,
        }
    }

    fn ready(&self, now: Instant) -> bool {
        matches!(self.config.mode, Mode::Freeze | Mode::Still)
            && self.left_at.is_some_and(|t| {
                now.checked_duration_since(t)
                    .is_some_and(|d| d >= self.config.delay)
            })
    }
}

#[derive(Debug, Default)]
pub struct SourceWindow {
    views: BTreeMap<ViewId, GhostView>,
}
impl SourceWindow {
    pub fn views(&self) -> &BTreeMap<ViewId, GhostView> {
        &self.views
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Running,
    Suspended,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachError {
    DuplicateView,
    StaleWindow,
    Exited,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detach {
    Unknown,
    ViewOnly,
    LastView(SourceId),
}

#[derive(Debug)]
pub struct ProcessSession {
    key: ProcessKey,
    sources: BTreeMap<SourceId, SourceWindow>,
    exited: bool,
}

impl ProcessSession {
    pub fn new(key: ProcessKey) -> Self {
        Self {
            key,
            sources: BTreeMap::new(),
            exited: false,
        }
    }
    pub fn key(&self) -> ProcessKey {
        self.key
    }
    pub fn sources(&self) -> &BTreeMap<SourceId, SourceWindow> {
        &self.sources
    }
    pub fn exited(&self) -> bool {
        self.exited
    }

    /// 首个视图才需要启动捕获。新视图默认活跃，等待第一次命中检测。
    pub fn attach(
        &mut self,
        source: SourceId,
        id: ViewId,
        config: ViewConfig,
    ) -> Result<bool, AttachError> {
        if self.exited {
            return Err(AttachError::Exited);
        }
        if self.sources.values().any(|s| s.views.contains_key(&id)) {
            return Err(AttachError::DuplicateView);
        }
        if self
            .sources
            .keys()
            .any(|s| s.hwnd == source.hwnd && *s != source)
        {
            return Err(AttachError::StaleWindow);
        }
        let views = &mut self.sources.entry(source).or_default().views;
        let first = views.is_empty();
        views.insert(
            id,
            GhostView {
                config,
                left_at: None,
                discover_until: None,
            },
        );
        Ok(first)
    }

    pub fn view_mut(&mut self, id: ViewId) -> Option<&mut GhostView> {
        self.sources.values_mut().find_map(|s| s.views.get_mut(&id))
    }

    /// 最后一个视图移除后，调用方负责恢复源窗口并释放捕获。
    pub fn detach(&mut self, id: ViewId) -> Detach {
        let Some((&source, window)) = self
            .sources
            .iter_mut()
            .find(|(_, s)| s.views.contains_key(&id))
        else {
            return Detach::Unknown;
        };
        window.views.remove(&id);
        if !window.views.is_empty() {
            return Detach::ViewOnly;
        }
        self.sources.remove(&source);
        Detach::LastView(source)
    }

    pub fn source_destroyed(&mut self, source: SourceId) -> Option<SourceWindow> {
        self.sources.remove(&source)
    }

    pub fn process_exited(&mut self) -> BTreeMap<SourceId, SourceWindow> {
        self.exited = true;
        std::mem::take(&mut self.sources)
    }

    /// 仅已核验为独占且用户允许的进程可挂起。定时器唤醒时必须重新求值。
    pub fn target(&self, now: Instant, permit: FreezePermit) -> Target {
        if permit == FreezePermit::Verified
            && !self.sources.is_empty()
            && self
                .sources
                .values()
                .flat_map(|s| s.views.values())
                .all(|v| v.ready(now))
        {
            Target::Suspended
        } else {
            Target::Running
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum FreezePermit {
    #[default]
    Denied,
    Verified,
}

#[test]
fn discovery_starts_on_first_show_and_ends_on_contact_or_timeout() {
    let now = Instant::now();
    let mut session = ProcessSession::new(ProcessKey {
        pid: 1,
        created_at: 1,
    });
    let source = SourceId {
        hwnd: 2,
        generation: 1,
    };
    let config = ViewConfig {
        crop: None,
        bounds: Rect::new(-100, 0, 100, 100).unwrap(),
        mode: Mode::Ghost,
        delay: Duration::ZERO,
        click_through: false,
        topmost: true,
    };
    for id in [ViewId(1), ViewId(2)] {
        session.attach(source, id, config).unwrap();
        session.view_mut(id).unwrap().first_shown(now);
    }
    let a = session.view_mut(ViewId(1)).unwrap();
    assert_eq!(a.sense(false, false, now), Display::Live);
    assert_eq!(a.sense(true, false, now), Display::Live);
    assert_eq!(a.sense(false, true, now), Display::Live);
    assert_eq!(a.sense(false, false, now), Display::Hidden);
    assert_eq!(a.sense(true, false, now), Display::Live);
    let b = session.view_mut(ViewId(2)).unwrap();
    assert_eq!(b.sense(false, false, now), Display::Live);
    let later = now + Duration::from_secs(1);
    assert_eq!(b.sense(false, false, later), Display::Hidden);
    assert_eq!(
        session.target(later, FreezePermit::Verified),
        Target::Running
    );
}
