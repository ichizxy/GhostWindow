//! 框选只覆盖预览视图，直到有效的松手才提交。输入同步处理，绘制可合并。
use crate::PreviewWindow;
use ghost_core::{Rect, Viewport};
use ghost_win32::{PlatformError, PreviewExit, PreviewInput, PreviewMode};
use std::{borrow::Cow, cell::Cell};

type Size = (u32, u32);

#[derive(Clone, Copy)]
enum State {
    Normal,
    InitialPicking,
    Picking,
    Dragging {
        start: (i32, i32),
        region: Option<Rect>,
    },
}

pub struct CropEditor<'a> {
    crop: &'a Cell<Option<Rect>>,
    draft: Cow<'a, CropDraft>,
}

/// 每个视图只保留自己的交互草稿。按事件短暂借用 config.crop，
/// 不跨过增删视图或可能重入的系统调用持有 ProcessSession 内部引用。
#[derive(Clone)]
pub struct CropDraft {
    state: Cell<State>,
    full: Cell<Option<Viewport>>,
}

impl CropDraft {
    pub fn new(select: bool) -> Self {
        Self::with_state(if select {
            State::Picking
        } else {
            State::Normal
        })
    }

    /// 从选择器交接到新浮窗时，首次按下前的系统失焦不撤销框选。
    pub fn from_picker() -> Self {
        Self::with_state(State::InitialPicking)
    }

    fn with_state(state: State) -> Self {
        Self {
            state: Cell::new(state),
            full: Cell::new(None),
        }
    }

    /// 换池立即撤销命中。拖动由下一次布局结束，以便窗口层配对释放指针捕获。
    pub fn invalidate_mapping(&self) {
        self.full.set(None);
    }

    pub fn bind<'a>(&'a self, crop: &'a mut Option<Rect>) -> CropEditor<'a> {
        CropEditor {
            crop: Cell::from_mut(crop),
            draft: Cow::Borrowed(self),
        }
    }
}

impl<'a> CropEditor<'a> {
    pub fn new(crop: &'a mut Option<Rect>, select: bool) -> Self {
        Self {
            crop: Cell::from_mut(crop),
            draft: Cow::Owned(CropDraft::new(select)),
        }
    }

    pub fn run(
        &self,
        window: &mut PreviewWindow,
        draw: impl FnMut(Size) -> Result<bool, PlatformError>,
    ) -> Result<PreviewExit, PlatformError> {
        window.run_interactive(Some(&|event| self.input(event)), draw)
    }

    /// 新纹理就绪后启用命中，返回实际视口和编辑边框（源纹理像素）。
    pub fn layout(&self, size: Size, client: Size) -> (Option<Viewport>, Option<Rect>) {
        self.compose(size, client, true)
    }

    /// 没有新帧时只按缓存尺寸绘制。换池会撤销命中映射，哪怕随后换回
    /// 相同尺寸（A → B → A），也只能由下一张新纹理重新启用。
    pub fn cached_layout(
        &self,
        cached: Size,
        client: Size,
        source: Size,
    ) -> (Option<Viewport>, Option<Rect>) {
        self.compose(
            cached,
            client,
            cached == source && self.draft.full.get().is_some(),
        )
    }

    fn compose(&self, size: Size, client: Size, ready: bool) -> (Option<Viewport>, Option<Rect>) {
        let full = Viewport::fit(size, None, client);
        let hit = if ready { full } else { None };
        let previous = self.draft.full.replace(hit);
        if (hit.is_none() || previous != hit)
            && matches!(self.draft.state.get(), State::Dragging { .. })
        {
            self.draft.state.set(State::Picking);
        }
        let crop = self.crop.get();
        let outline = match self.draft.state.get() {
            State::Normal => {
                return (
                    if crop.is_none() {
                        full
                    } else {
                        Viewport::fit(size, crop, client)
                    },
                    None,
                );
            }
            State::InitialPicking | State::Picking => crop.and_then(|r| r.clipped(size)),
            State::Dragging { region, .. } => region,
        };
        (full, outline.or_else(|| full.map(|v| v.source)))
    }

    pub fn input(&self, event: PreviewInput) -> PreviewMode {
        match (event, self.draft.state.get()) {
            (PreviewInput::Begin, _) => self.draft.state.set(State::Picking),
            (PreviewInput::Reset, _) => {
                self.crop.set(None);
                self.draft.state.set(State::Normal);
            }
            (PreviewInput::Interrupted, State::InitialPicking) => {}
            (PreviewInput::Cancel | PreviewInput::Interrupted, _) => {
                self.draft.state.set(State::Normal)
            }
            (PreviewInput::Resize(client), state) => {
                if client.0 != 0
                    && client.1 != 0
                    && let Some(v) = self.draft.full.get()
                {
                    self.draft.full.set(Viewport::fit(
                        (v.source.width.get(), v.source.height.get()),
                        None,
                        client,
                    ));
                }
                if matches!(state, State::Dragging { .. }) {
                    self.draft.state.set(State::Picking);
                }
            }
            (PreviewInput::Press(start), State::InitialPicking | State::Picking) => {
                if self.draft.full.get().is_some_and(|v| v.contains(start)) {
                    self.draft.state.set(State::Dragging {
                        start,
                        region: None,
                    });
                } else {
                    self.draft.state.set(State::Picking);
                }
            }
            (PreviewInput::Motion(p) | PreviewInput::Release(p), State::Dragging { start, .. }) => {
                let region = self.draft.full.get().and_then(|v| v.selection(start, p));
                if matches!(event, PreviewInput::Motion(_)) {
                    self.draft.state.set(State::Dragging { start, region });
                } else if let Some(r) = region {
                    self.crop.set(Some(r));
                    self.draft.state.set(State::Normal);
                } else {
                    self.draft.state.set(State::Picking);
                }
            }
            _ => {}
        }
        match self.draft.state.get() {
            State::Normal => PreviewMode::Normal,
            State::InitialPicking | State::Picking => PreviewMode::Picking,
            State::Dragging { .. } => PreviewMode::Dragging,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PreviewInput::*;

    #[test]
    fn explicit_input_ends_the_picker_handoff_even_without_a_valid_drag() {
        for (event, mode) in [
            (Cancel, PreviewMode::Normal),
            (Reset, PreviewMode::Normal),
            (Begin, PreviewMode::Picking),
            (Press((20, 5)), PreviewMode::Picking), // 黑边
            (Press((20, 80)), PreviewMode::Dragging),
        ] {
            let mut crop = None;
            let draft = CropDraft::from_picker();
            let editor = draft.bind(&mut crop);
            editor.layout((320, 180), (320, 320));
            assert_eq!(editor.input(event), mode);
            assert_eq!(editor.input(Interrupted), PreviewMode::Normal);
            assert_eq!(editor.input(Release((100, 120))), PreviewMode::Normal);
            assert!(crop.is_none());
        }
    }

    #[test]
    fn only_valid_release_commits_and_reset_clears() {
        let original = Rect::new(640, 150, 160, 220);
        let mut crop = original;
        let e = CropEditor::new(&mut crop, false);
        let layout = || e.layout((800, 400), (400, 400));
        assert_eq!(layout().0.unwrap().source, original.unwrap());
        e.input(Begin);
        assert_eq!(layout().1, original);
        assert_eq!(e.input(Press((100, 90))), PreviewMode::Picking);
        assert_eq!(e.input(Press((100, 120))), PreviewMode::Dragging);
        e.input(Motion((0, 100)));
        assert_eq!(layout().1, Rect::new(0, 0, 200, 40));
        e.input(Cancel);
        e.input(Release((0, 100)));
        assert_eq!(e.crop.get(), original);
        e.input(Begin);
        e.input(Press((100, 120)));
        assert_eq!(e.input(Release((100, 120))), PreviewMode::Picking);
        e.input(Press((100, 120)));
        assert_eq!(e.input(Release((500, 450))), PreviewMode::Normal);
        assert_eq!(e.crop.get(), Rect::new(200, 40, 600, 360));
        e.input(Reset);
        assert_eq!(crop, None);
    }

    #[test]
    fn pool_reset_disarms_selection_until_a_new_texture_arrives() {
        let a = (640, 360);
        let b = (320, 240);
        let original = Rect::new(420, 20, 60, 40);
        let mut crop = original;
        let e = CropEditor::new(&mut crop, true);
        let full = e.layout(a, a);
        assert_eq!(e.input(Press((200, 50))), PreviewMode::Dragging);
        e.input(Motion((300, 200)));
        // 普通空帧不打断拖动。换池的那次空帧立即清除草稿并结束捕获。
        assert_eq!(e.cached_layout(a, a, a).1, Rect::new(200, 50, 100, 150));
        assert_eq!(e.input(Query), PreviewMode::Dragging);
        e.draft.invalidate_mapping();
        assert_eq!(e.cached_layout(a, a, b), full);
        assert_eq!(e.input(Query), PreviewMode::Picking);
        assert_eq!(e.input(Release((300, 200))), PreviewMode::Picking);
        assert_eq!(e.input(Press((100, 50))), PreviewMode::Picking);
        e.input(Resize((480, 270)));
        e.cached_layout(a, (480, 270), a);
        assert_eq!(e.input(Press((100, 50))), PreviewMode::Picking);
        e.input(Release((300, 200)));
        assert_eq!(e.crop.get(), original);
        e.layout(a, (480, 270));
        assert_eq!(e.input(Press((60, 30))), PreviewMode::Dragging);
        assert_eq!(e.input(Release((180, 120))), PreviewMode::Normal);
        assert_eq!(crop, Rect::new(80, 40, 160, 120));
    }

    #[test]
    fn resized_source_or_client_invalidates_an_unfinished_drag() {
        let mut crop = Rect::new(420, 20, 60, 40);
        let e = CropEditor::new(&mut crop, true);
        e.layout((640, 360), (640, 360));
        e.input(Press((200, 50)));
        e.layout((320, 240), (640, 360));
        assert_eq!(e.input(Release((300, 200))), PreviewMode::Picking);
        e.input(Press((200, 50)));
        e.input(Resize((400, 300)));
        assert_eq!(e.input(Release((300, 200))), PreviewMode::Picking);
        e.input(Cancel);
        assert_eq!(e.layout((320, 240), (400, 300)), (None, None));
        assert_eq!(crop, Rect::new(420, 20, 60, 40));
    }
}
