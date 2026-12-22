//! 输入后端接收视图坐标，按渲染时的内容区逆映射至源窗口。
use ghost_core::{Rect, SourceId, ViewConfig};
use ghost_win32::PlatformError;

pub trait InputRouter {
    type Event;
    fn forward(
        &mut self,
        source: SourceId,
        view: &ViewConfig,
        content: Rect,
        event: Self::Event,
    ) -> Result<(), PlatformError>;
}

use ghost_core::Viewport;
use ghost_win32::proxy::{Button, Hit, Mouse, Target};
pub use ghost_win32::proxy::{Event, Source, Status};
use std::{cell::Cell, rc::Rc};

type Size = (u32, u32);
#[derive(Clone, Copy, PartialEq, Eq)]
struct Layout {
    image: Size,
    client: Size,
    viewport: Viewport,
}

#[derive(Default)]
struct Mapping {
    layout: Cell<Option<Layout>>,
    revision: Cell<u64>,
}

impl Mapping {
    fn invalidate(&self) {
        self.revision.set(self.revision.get().wrapping_add(1));
        self.layout.set(None);
    }

    fn commit(&self, revision: u64, layout: Layout) {
        if self.revision.get() == revision {
            self.layout.set(Some(layout));
        }
    }
}

fn clear_binding(event: Event, dragging: bool) -> bool {
    dragging
        || !matches!(
            event,
            Event::Pointer {
                mouse: Mouse::Move | Mouse::Wheel { .. },
                ..
            }
        )
}

fn accepts(held: Option<Button>, event: Mouse) -> bool {
    match event {
        Mouse::Down(_) | Mouse::Wheel { .. } => held.is_none(),
        Mouse::Up(button) => held == Some(button),
        Mouse::Move => true,
    }
}

/// 同一个源共用核验信息。指针捕获、按键目标和命中布局绝不跨视图共享。
pub struct Proxy {
    source: Rc<Source>,
    enabled: Cell<bool>,
    mapping: Mapping,
    drag: Cell<Option<(Hit, Button)>>,
    keyboard: Cell<Option<Target>>,
    failed: Cell<bool>,
    errors: Cell<u64>,
}

impl Proxy {
    pub fn new(source: Rc<Source>, enabled: bool) -> Self {
        Self {
            source,
            enabled: Cell::new(enabled),
            mapping: Mapping::default(),
            drag: Cell::new(None),
            keyboard: Cell::new(None),
            failed: Cell::new(false),
            errors: Cell::new(0),
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.get()
    }
    pub fn errors(&self) -> u64 {
        self.errors.get()
    }
    pub fn dragging(&self) -> bool {
        self.drag.get().is_some()
    }

    /// Present 前取票。尺寸变化、编辑、换池或隐藏使旧票失效，包括呈现中重入的消息。
    pub fn revision(&self) -> u64 {
        self.mapping.revision.get()
    }

    pub fn needs_layout(&self, image: Size, client: Size, viewport: Viewport) -> bool {
        self.mapping.layout.get()
            != Some(Layout {
                image,
                client,
                viewport,
            })
    }

    pub fn presented(&self, revision: u64, image: Size, client: Size, viewport: Viewport) {
        self.mapping.commit(
            revision,
            Layout {
                image,
                client,
                viewport,
            },
        );
    }

    fn cancel(&self) -> Result<(), PlatformError> {
        self.keyboard.set(None);
        if let Some((hit, button)) = self.drag.take() {
            self.source.cancel(hit, button)?;
        } else {
            self.source.flush()?;
        }
        Ok(())
    }

    pub fn input(&self, event: Event) -> Status {
        let result = self.handle(event);
        let mut warn = false;
        if result.is_err() {
            if clear_binding(event, self.dragging()) {
                let _ = self.cancel();
            }
            self.errors.set(self.errors.get() + 1);
            // 连续鼠标移动失败不能反复提示；第一次明确操作失败才发声。
            if matches!(
                event,
                Event::Pointer {
                    mouse: Mouse::Down(_) | Mouse::Wheel { .. },
                    ..
                } | Event::Key(_)
            ) {
                warn = !self.failed.replace(true);
            }
        }
        Status {
            enabled: self.enabled(),
            dragging: self.dragging(),
            warn,
        }
    }

    fn handle(&self, event: Event) -> Result<(), PlatformError> {
        use Event::*;
        match event {
            Query => return Ok(()),
            Toggle => {
                self.enabled.set(!self.enabled());
                self.failed.set(false);
                return self.cancel();
            }
            Cancel => return self.cancel(),
            Invalidate => {
                self.mapping.invalidate();
                return self.cancel();
            }
            _ => {}
        }
        let Some(layout) = self.mapping.layout.get().filter(|_| self.enabled()) else {
            return Ok(());
        };
        match event {
            Key(key) => {
                if let Some(target) = self.keyboard.get() {
                    self.source.key(layout.image, target, key)?;
                }
            }
            Pointer {
                mouse,
                point,
                modifiers,
            } => {
                let drag = self.drag.get();
                if !accepts(drag.map(|(_, b)| b), mouse) {
                    return Ok(());
                }
                if matches!(mouse, Mouse::Down(_)) {
                    self.keyboard.set(None);
                }
                let Some(texel) = layout.viewport.texel(point, drag.is_some()) else {
                    return Ok(());
                };
                let inside = layout.viewport.contains(point);
                let hit =
                    self.source
                        .pointer(layout.image, texel, drag, inside, mouse, modifiers)?;
                match mouse {
                    Mouse::Down(button) => {
                        self.drag.set(Some((hit, button)));
                        self.keyboard.set(Some(hit.target));
                        self.failed.set(false);
                    }
                    Mouse::Move => {
                        if let Some((_, button)) = drag {
                            self.drag.set(Some((hit, button)));
                        }
                    }
                    Mouse::Up(_) => self.drag.set(None),
                    Mouse::Wheel { .. } => self.failed.set(false),
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hover_rejection_does_not_revoke_a_previous_click() {
        let pointer = |mouse| Event::Pointer {
            mouse,
            point: (8, 8),
            modifiers: 0,
        };
        assert!(!clear_binding(pointer(Mouse::Move), false));
        assert!(clear_binding(pointer(Mouse::Move), true));
        assert!(clear_binding(pointer(Mouse::Down(Button::Left)), false));
        assert!(clear_binding(Event::Cancel, false));
    }

    #[test]
    fn release_must_pair_with_this_views_own_button() {
        use Button::*;
        use Mouse::*;
        assert!(accepts(None, Down(Right)));
        assert!(!accepts(None, Up(Right)));
        assert!(!accepts(Some(Left), Up(Right)));
        assert!(!accepts(Some(Left), Down(Right)));
        assert!(!accepts(
            Some(Left),
            Wheel {
                delta: 120,
                horizontal: false
            }
        ));
        assert!(accepts(Some(Left), Move));
        assert!(accepts(Some(Left), Up(Left)));
    }

    #[test]
    fn only_the_affected_view_loses_its_layout_on_reentrant_resize() {
        let image = (640, 360);
        let client = (200, 200);
        let layout = |x| Layout {
            image,
            client,
            viewport: Viewport::fit(image, Rect::new(x, 0, 100, 100), client).unwrap(),
        };
        let a = Mapping::default();
        let b = Mapping::default();
        a.commit(0, layout(0));
        b.commit(0, layout(100));
        a.invalidate();
        a.commit(0, layout(0));
        assert!(a.layout.get().is_none());
        assert_eq!(
            b.layout.get().unwrap().viewport.texel((0, 0), false),
            Some((100, 0))
        );
        a.commit(a.revision.get(), layout(200));
        assert_eq!(
            a.layout.get().unwrap().viewport.texel((0, 0), false),
            Some((200, 0))
        );
    }
}
