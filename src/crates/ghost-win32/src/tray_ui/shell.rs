//! 通知图标与原生弹出菜单。命令 ID 只在本次菜单存在期间有效。
use super::*;

pub(super) struct Icon(pub HICON);
impl Drop for Icon {
    fn drop(&mut self) {
        // SAFETY: 仅管理本模块创建的私人图标。
        unsafe {
            DestroyIcon(self.0);
        }
    }
}

impl Icon {
    pub fn new() -> Result<Self, PlatformError> {
        // 正向 BGRA：深青底，浅色幽灵，两个透底的眼睛。2×2 覆盖率抗锯齿。
        let mut pixels = [0u32; 32 * 32];
        for y in 0..64i32 {
            for x in 0..64i32 {
                let dx = x - x.clamp(14, 49);
                let dy = y - y.clamp(14, 49);
                if dx * dx + dy * dy > 14 * 14 {
                    continue;
                }
                let head = (x - 32).pow(2) + (y - 30).pow(2) < 18 * 18;
                let hem =
                    y >= 30 && (15..=49).contains(&x) && y < 52 - ((x - 16) % 16 - 8).abs() / 2;
                let eyes =
                    (25..=33).contains(&y) && ((23..=27).contains(&x) || (37..=41).contains(&x));
                pixels[(y / 2 * 32 + x / 2) as usize] += if (head || hem) && !eyes {
                    0x3f3c3f3e
                } else {
                    0x3f001d1c
                };
            }
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: 32,
                biHeight: -32,
                biBitCount: 32,
                biPlanes: 1,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = null_mut();
        // SAFETY: 位图尺寸和位深与像素、掩码缓冲区一致；CreateIconIndirect 复制两张位图。
        unsafe {
            let color =
                CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if color.is_null() {
                return Err(PlatformError::last("CreateDIBSection"));
            }
            bits.cast::<u32>()
                .copy_from_nonoverlapping(pixels.as_ptr(), pixels.len());
            let mask = CreateBitmap(32, 32, 1, 1, [0u8; 128].as_ptr().cast());
            let handle = if mask.is_null() {
                null_mut()
            } else {
                CreateIconIndirect(&ICONINFO {
                    fIcon: 1,
                    hbmColor: color,
                    hbmMask: mask,
                    ..Default::default()
                })
            };
            let icon = if handle.is_null() {
                Err(PlatformError::last("CreateIconIndirect"))
            } else {
                Ok(Self(handle))
            };
            DeleteObject(mask);
            DeleteObject(color);
            icon
        }
    }
}

pub(super) enum Command {
    Show,
    Exit,
    Act(Action),
}

struct Menu(HMENU);
impl Drop for Menu {
    fn drop(&mut self) {
        // SAFETY: 已转移给父菜单的子菜单不再单独销毁。
        unsafe {
            DestroyMenu(self.0);
        }
    }
}

impl Menu {
    fn new() -> Result<Self, PlatformError> {
        // SAFETY: 创建未绑定窗口的独立菜单句柄。
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return Err(PlatformError::last("CreatePopupMenu"));
        }
        Ok(Self(menu))
    }

    fn append(&self, flags: u32, id: usize, text: &str) -> Result<(), PlatformError> {
        // SAFETY: 系统在调用期间复制字符串，MF_POPUP 时 id 为有效菜单句柄。
        if unsafe { AppendMenuW(self.0, flags, id, wide(text).as_ptr()) } == 0 {
            return Err(PlatformError::last("AppendMenuW"));
        }
        Ok(())
    }

    fn item(
        &self,
        commands: &mut Vec<Command>,
        text: &str,
        command: Command,
    ) -> Result<(), PlatformError> {
        commands.push(command);
        self.append(MF_STRING, commands.len(), text)
    }
}

fn label(title: &str) -> String {
    let mut chars = title.chars().map(|c| if c.is_control() { ' ' } else { c });
    let mut name: String = chars.by_ref().take(38).collect();
    if chars.next().is_some() {
        name.push('…');
    }
    name.replace('&', "&&")
}

impl Window {
    fn notify(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: TRAY,
            hIcon: self.icon.0,
            Anonymous: NOTIFYICONDATAW_0 {
                uVersion: NOTIFYICON_VERSION_4,
            },
            ..Default::default()
        };
        let mut tip = [0u16; 128];
        for (to, from) in tip.iter_mut().zip("幽灵窗口".encode_utf16()) {
            *to = from;
        }
        nid.szTip = tip;
        nid
    }

    pub(super) fn add_icon(&self) -> bool {
        let nid = self.notify();
        // SAFETY: 窗口及图标存活到 NIM_DELETE，Shell 在调用时复制其余字段。
        unsafe {
            (Shell_NotifyIconW(NIM_ADD, &nid) != 0 || Shell_NotifyIconW(NIM_MODIFY, &nid) != 0)
                && Shell_NotifyIconW(NIM_SETVERSION, &nid) != 0
        }
    }

    pub(super) fn remove_icon(&self) {
        // SAFETY: 使用注册时相同的窗口和图标 ID。
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &self.notify());
        }
    }

    pub(super) fn menu(
        &self,
        tray: Option<POINT>,
        sessions: &[Session],
    ) -> Result<Option<Command>, PlatformError> {
        let root = Menu::new()?;
        let mut commands = vec![];
        root.item(&mut commands, "新建浮窗(&N)…", Command::Show)?;
        let mut counts = std::collections::HashMap::new();
        if !sessions.is_empty() {
            root.append(MF_SEPARATOR, 0, "")?;
            for s in sessions {
                let sub = Menu::new()?;
                let mut name = label(&s.title);
                let count = counts.entry(name.clone()).or_insert(0);
                *count += 1;
                if *count > 1 {
                    name.push_str(&format!(" ({count})"));
                }
                if s.starting {
                    name.push_str(" · 正在创建");
                }
                if s.can_restore {
                    name.push_str(" · 已停放");
                    sub.item(
                        &mut commands,
                        "还原原窗口(&R)",
                        Command::Act(Action::Restore(s.id)),
                    )?;
                } else if s.can_park {
                    sub.item(
                        &mut commands,
                        "停放原窗口(&P)",
                        Command::Act(Action::Park(s.id)),
                    )?;
                }
                let close = if s.can_restore {
                    "关闭并还原(&C)"
                } else {
                    "关闭浮窗(&C)"
                };
                sub.item(&mut commands, close, Command::Act(Action::Close(s.id)))?;
                root.append(MF_POPUP, sub.0 as usize, &name)?;
                std::mem::forget(sub);
            }
            if sessions.len() > 1 {
                let all = if sessions.iter().any(|s| s.can_restore) {
                    "全部关闭并还原(&A)"
                } else {
                    "关闭全部浮窗(&A)"
                };
                root.item(&mut commands, all, Command::Act(Action::CloseAll))?;
            }
        }
        root.append(MF_SEPARATOR, 0, "")?;
        root.item(
            &mut commands,
            "恢复遗留窗口(&R)…",
            Command::Act(Action::Recover),
        )?;
        root.item(&mut commands, "退出(&X)", Command::Exit)?;
        // SAFETY: 菜单由本栈帧保活到模态跟踪结束。仅使用返回值映射命令，避免过期 WM_COMMAND。
        let id = unsafe {
            let mut point = if let Some(anchor) = tray {
                anchor
            } else {
                let mut r = RECT::default();
                if GetWindowRect(self.control(MANAGE), &mut r) == 0 {
                    return Err(PlatformError::last("GetWindowRect(manage)"));
                }
                POINT {
                    x: r.left,
                    y: r.top,
                }
            };
            if point.x == -1 && point.y == -1 {
                GetCursorPos(&mut point);
            }
            SetForegroundWindow(self.hwnd);
            let result = TrackPopupMenu(
                root.0,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                point.x,
                point.y,
                0,
                self.hwnd,
                null(),
            );
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
            if result == 0 && tray.is_some() {
                Shell_NotifyIconW(NIM_SETFOCUS, &self.notify());
            }
            result
        };
        Ok(if id > 0 && id as usize <= commands.len() {
            Some(commands.swap_remove(id as usize - 1))
        } else {
            None
        })
    }
}

#[test]
fn process_titles_cannot_define_menu_accelerators() {
    assert_eq!(label("甲&乙\tCtrl+N\n"), "甲&&乙 Ctrl+N ");
    assert_eq!(label(&"📖".repeat(50)), format!("{}…", "📖".repeat(38)));
}
