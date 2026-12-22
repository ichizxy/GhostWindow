//! DWM 只为当前可见的整行保留缩略图；不取屏幕像素，也不为预览开捕获线程。
use super::*;
use windows_sys::Win32::Graphics::Dwm::*;

pub(super) struct Thumbnail(isize);

impl Drop for Thumbnail {
    fn drop(&mut self) {
        // SAFETY: 每个成功注册的句柄由一个 Thumbnail 持有。
        unsafe {
            DwmUnregisterThumbnail(self.0);
        }
    }
}

fn fit(area: RECT, size: SIZE) -> Option<RECT> {
    if size.cx <= 0 || size.cy <= 0 {
        return None;
    }
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    let scale = (w as f64 / size.cx as f64).min(h as f64 / size.cy as f64);
    let width = (size.cx as f64 * scale).round().max(1.) as i32;
    let height = (size.cy as f64 * scale).round().max(1.) as i32;
    let (left, top) = (area.left + (w - width) / 2, area.top + (h - height) / 2);
    Some(RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    })
}

impl Thumbnail {
    fn new(window: HWND, source: HWND, area: RECT) -> Option<Self> {
        let mut handle = 0;
        let mut size = SIZE::default();
        // SAFETY: 目标是本进程顶层窗口，源是枚举的借用句柄。应用退出等失败时仅保留标题和图标。
        unsafe {
            if DwmRegisterThumbnail(window, source, &mut handle) < 0 {
                return None;
            }
            let thumb = Self(handle);
            if DwmQueryThumbnailSourceSize(handle, &mut size) < 0 {
                return None;
            }
            let props = DWM_THUMBNAIL_PROPERTIES {
                dwFlags: DWM_TNP_VISIBLE | DWM_TNP_RECTDESTINATION,
                fVisible: 1,
                rcDestination: fit(area, size)?,
                ..Default::default()
            };
            (DwmUpdateThumbnailProperties(handle, &props) >= 0).then_some(thumb)
        }
    }
}

fn app_icon(source: HWND) -> Option<shell::Icon> {
    let mut icon = 0usize;
    // SAFETY: 只为可见项尝试一次短超时查询，立即复制图标；不销毁源窗口的原件。
    unsafe {
        SendMessageTimeoutW(
            source,
            WM_GETICON,
            ICON_SMALL2 as usize,
            0,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            16,
            &mut icon,
        );
        if icon == 0 {
            icon = GetClassLongPtrW(source, GCLP_HICONSM);
        }
        if icon == 0 {
            icon = GetClassLongPtrW(source, GCLP_HICON);
        }
        if icon == 0 {
            return None;
        }
        let handle = CopyIcon(icon as HICON);
        if handle.is_null() {
            None
        } else {
            Some(shell::Icon(handle))
        }
    }
}

fn rounded(dc: HDC, r: RECT, radius: i32, color: u32) {
    // SAFETY: 调用者已保存当前 DC，使用系统共享画笔和画刷。
    unsafe {
        SelectObject(dc, GetStockObject(DC_BRUSH));
        SelectObject(dc, GetStockObject(DC_PEN));
        SetDCBrushColor(dc, color);
        SetDCPenColor(dc, color);
        RoundRect(dc, r.left, r.top, r.right, r.bottom, radius * 2, radius * 2);
    }
}

fn text(dc: HDC, mut r: RECT, title: &str, color: u32, alignment: u32) {
    // SAFETY: 未使用 DT_MODIFYSTRING，标题缓冲区在绘制完成前一直有效。
    unsafe {
        SetTextColor(dc, color);
        DrawTextW(
            dc,
            wide(title).as_ptr(),
            -1,
            &mut r,
            alignment | DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS,
        );
    }
}

fn inset(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        right: r.right - dx,
        top: r.top + dy,
        bottom: r.bottom - dy,
    }
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

impl Window {
    pub(super) fn update_thumbnails(&self) {
        let list = self.control(LIST);
        let p = &self.picker;
        let rows = p.rows.borrow();
        if rows.is_empty() {
            return;
        }
        // SAFETY: 只在本线程同步查询列表的原生可见范围，DWM 目标坐标相对于父窗口客户区。
        let (start, bounds) = unsafe {
            let start = SendMessageW(list, LB_GETTOPINDEX, 0, 0) as usize;
            let mut bounds = RECT::default();
            GetClientRect(list, &mut bounds);
            MapWindowPoints(list, self.hwnd, (&raw mut bounds).cast(), 2);
            (start, bounds)
        };
        p.first.set(Some(start));
        let mut live = p.thumbnails.borrow_mut();
        live.clear();
        let count = (bounds.bottom - bounds.top) / p.px(84);
        for (line, row) in rows.iter().skip(start).take(count as usize).enumerate() {
            let area = rect(
                bounds.left + p.px(12),
                bounds.top + p.px(10) + line as i32 * p.px(84),
                p.px(108),
                p.px(64),
            );
            if let Some(thumb) = Thumbnail::new(self.hwnd, row.source.hwnd as HWND, area) {
                live.push(thumb);
            }
        }
    }

    pub(super) fn draw(&self, item: &DRAWITEMSTRUCT) {
        let p = &self.picker;
        let px = |n| p.px(n);
        let dc = item.hDC;
        let r = item.rcItem;
        let id = item.CtlID as usize;
        let active = item.itemState & ODS_SELECTED != 0;
        let focus = item.itemState & ODS_FOCUS != 0;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let hc = p.contrast.get();
        // SAFETY: 系统在 WM_DRAWITEM 期间借出 DC 和裁剪区域。所有选择对象均在返回时恢复。
        unsafe {
            let state = SaveDC(dc);
            if state == 0 {
                return;
            }
            SelectObject(dc, p.font.get());
            SetBkMode(dc, TRANSPARENT as i32);
            let fg = GetSysColor(COLOR_WINDOWTEXT);
            let bg = GetSysColor(COLOR_WINDOW);
            let accent = if hc {
                GetSysColor(COLOR_HIGHLIGHT)
            } else {
                0x696800
            };
            let selected_fg = if hc {
                GetSysColor(COLOR_HIGHLIGHTTEXT)
            } else {
                0xffffff
            };
            FillRect(dc, &r, GetSysColorBrush(COLOR_WINDOW));
            if id == LIST {
                if let Some(row) = p.rows.borrow().get(item.itemID as usize) {
                    let top = SendMessageW(item.hwndItem, LB_GETTOPINDEX, 0, 0) as usize;
                    if p.first.get() != Some(top) {
                        p.first.set(Some(top));
                        self.send(Event::Scroll);
                    }
                    if active {
                        rounded(
                            dc,
                            inset(r, 0, px(2)),
                            px(9),
                            if hc { accent } else { 0xeff6e2 },
                        );
                        rounded(
                            dc,
                            rect(r.left, r.top + px(26), px(4), px(32)),
                            px(2),
                            accent,
                        );
                    }
                    let area = rect(r.left + px(10), r.top + px(8), px(112), px(68));
                    rounded(dc, area, px(4), if hc { bg } else { 0xf3f1ee });
                    let icon = row
                        .icon
                        .get_or_init(|| app_icon(row.source.hwnd as HWND))
                        .as_ref()
                        .map_or_else(|| LoadIconW(null_mut(), IDI_APPLICATION), |icon| icon.0);
                    let side = px(18);
                    DrawIconEx(
                        dc,
                        r.left + px(138),
                        r.top + (px(84) - side) / 2,
                        icon,
                        side,
                        side,
                        0,
                        null_mut(),
                        DI_NORMAL,
                    );
                    let title = RECT {
                        left: r.left + px(165),
                        right: r.right - px(14),
                        ..r
                    };
                    text(
                        dc,
                        title,
                        &row.source.title,
                        if active && hc { selected_fg } else { fg },
                        DT_LEFT,
                    );
                } else if p.rows.borrow().is_empty() {
                    text(dc, r, picker::EMPTY, fg, DT_CENTER);
                }
            } else if let Some((_, label)) =
                picker::BUTTONS.iter().find(|(control, _)| *control == id)
            {
                let (fill, ink) = if disabled {
                    (GetSysColor(COLOR_BTNFACE), GetSysColor(COLOR_GRAYTEXT))
                } else if id == FULL || (active && hc) {
                    (if active && !hc { 0x535200 } else { accent }, selected_fg)
                } else if matches!(id, REFRESH | MANAGE) && !active {
                    (bg, if hc { fg } else { accent })
                } else {
                    (
                        if hc {
                            bg
                        } else if active {
                            0xdfd9d4
                        } else {
                            0xf4f2ef
                        },
                        fg,
                    )
                };
                rounded(dc, r, px(7), fill);
                text(dc, r, label, ink, DT_CENTER);
            }
            if focus && (id != LIST || hc) {
                DrawFocusRect(dc, &inset(r, px(4), px(4)));
            }
            RestoreDC(dc, state);
        }
    }
}

#[test]
fn fit_centers_portrait_or_landscape_without_stretching() {
    let area = rect(4, 8, 108, 64);
    let a = fit(area, SIZE { cx: 500, cy: 1000 }).unwrap();
    assert_eq!((a.left, a.top, a.right, a.bottom), (42, 8, 74, 72));
    let b = fit(area, SIZE { cx: 216, cy: 64 }).unwrap();
    assert_eq!((b.left, b.top, b.right, b.bottom), (4, 24, 112, 56));
    assert!(fit(area, SIZE { cx: 0, cy: 1 }).is_none());
}
