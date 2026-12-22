#![windows_subsystem = "windows"]

mod child;
use child::{Event, Group};
use ghost::Binding;
use ghost_win32::{
    WindowSnapshot, login_session, process_created_at,
    tray_ui::{self, Action, Manager, Session},
};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    path::PathBuf,
    process::{self, ExitCode},
    sync::mpsc::{self, Receiver, Sender},
    time::{Duration, Instant},
};

struct Tray {
    filter: Option<u32>,
    groups: Vec<Group>,
    next: u64,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    path: PathBuf,
    created_at: String,
    dirty: bool,
    write_warning: bool,
    last: Value,
}

type Error = (&'static str, &'static str);

impl Tray {
    fn new() -> Result<Self, String> {
        let filter = env::var_os("GHOST_TRAY_SOURCE_PID")
            .map(|s| {
                s.to_str()
                    .and_then(|v| v.parse::<u32>().ok())
                    .filter(|p| *p != 0)
                    .ok_or("GHOST_TRAY_SOURCE_PID 必须是有效的进程 ID。")
            })
            .transpose()?;
        let root = env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or("找不到本地应用数据目录。")?;
        let session = login_session().map_err(|_| "无法确认登录会话。")?;
        let created_at = process_created_at(process::id())
            .map_err(|_| "无法确认托盘进程身份。")?
            .to_string();
        let (tx, rx) = mpsc::channel();
        Ok(Self {
            filter,
            groups: Vec::new(),
            next: 1,
            tx,
            rx,
            path: root
                .join("GhostWindow/tray-v1")
                .join(format!("{session}.json")),
            created_at,
            dirty: true,
            write_warning: false,
            last: json!({"action":"start","error":null}),
        })
    }

    fn publish(&mut self, running: bool) -> io::Result<()> {
        if !self.dirty {
            return Ok(());
        }
        let data = json!({
            "pid":process::id(), "created_at":self.created_at,"running":running,
            "sessions":self.groups, "last":self.last,
        });
        fs::create_dir_all(self.path.parent().unwrap())?;
        let tmp = self.path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&data)?)?;
        fs::rename(&tmp, &self.path)?;
        self.dirty = false;
        self.write_warning = false;
        Ok(())
    }

    fn open(&mut self, window: WindowSnapshot, select: bool, park: bool) -> Result<(), Error> {
        if self.groups.iter().any(|g| g.hwnd == window.hwnd) {
            return Err(("already_open", "已有此窗口的浮窗。请在浮窗中复制视图。"));
        }
        let stale = ("missing", "源窗口已改变，请重新选择。");
        let source = Binding::selected(self.next, &window).ok_or(stale)?;
        if !self.include(source.hwnd, source.pid) {
            return Err(stale);
        }
        let current = ghost_window::snapshot(source.hwnd).map_err(|_| stale)?;
        if !source.matches(&current) {
            return Err(stale);
        }
        let group =
            Group::start(source, current.title, select, park, self.tx.clone()).map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    ("preview_missing", "找不到同目录下的 ghost.exe。")
                } else {
                    ("preview_start", "无法启动浮窗。")
                }
            })?;
        self.groups.push(group);
        Ok(())
    }

    fn target(&mut self, id: u64) -> Result<&mut Group, Error> {
        self.groups
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or(("missing", "这组浮窗已关闭。"))
    }

    fn command(&mut self, action: Action) -> Result<Option<String>, Error> {
        let (name, id) = match &action {
            Action::Open { .. } => ("open", Some(self.next)),
            Action::Park(id) => ("park", Some(*id)),
            Action::Restore(id) => ("restore", Some(*id)),
            Action::Close(id) => ("close", Some(*id)),
            Action::CloseAll => ("close_all", None),
            Action::Recover => ("recover", None),
        };
        self.last = json!({"action":name,"id":id,"error":null});
        self.dirty = true;
        match action {
            Action::Open {
                source,
                select,
                park,
            } => {
                let result = self.open(*source, select, park);
                self.next += 1;
                result?;
            }
            Action::Park(id) => self.target(id)?.request(true)?,
            Action::Restore(id) => self.target(id)?.request(false)?,
            Action::Close(id) => self.target(id)?.close(),
            Action::CloseAll => self.groups.iter_mut().for_each(Group::close),
            Action::Recover => {
                let count = ghost_window::recover_parking()
                    .map_err(|_| ("restore_failed", "部分原窗口未能还原，请稍后重试。"))?;
                self.last["count"] = json!(count);
                return Ok(Some(if count == 0 {
                    "没有待恢复的窗口。".into()
                } else {
                    format!("已处理 {count} 条停放记录。")
                }));
            }
        }
        Ok(None)
    }

    fn event(&mut self, event: Event) -> Option<String> {
        let (id, result) = match event {
            Event::Changed(id, data) => {
                self.target(id).ok()?.update(&data);
                let action = data["tray"].as_str().unwrap_or("duplicate");
                self.last =
                    json!({"action":action,"id":id,"error":data["error"],"parked":data["parked"]});
                if data["parking"].is_object() {
                    self.last["parking"] = data["parking"].clone();
                }
                (id, data)
            }
            Event::Closed(id, data) => {
                self.last = json!({"action":"closed","id":id,"error":data["error"],"result":data});
                (id, data)
            }
        };
        self.dirty = true;
        let index = self.groups.iter().position(|group| group.id == id)?;
        let warning = result["message"].as_str().map(|message| {
            let message = if result["error"] == "restore_failed" {
                "未能确认原窗口已还原，请从菜单选择「恢复遗留窗口…」重试。"
            } else {
                message
            };
            format!(
                "{}\n{message}",
                self.groups[index]
                    .title
                    .chars()
                    .take(60)
                    .collect::<String>()
            )
        });
        if self.last["action"] == "closed" {
            self.groups.remove(index);
        }
        warning
    }
}

impl Manager for Tray {
    fn include(&self, _hwnd: u64, pid: u32) -> bool {
        pid != process::id() && self.filter.is_none_or(|filter| filter == pid)
    }

    fn isolated(&self) -> bool {
        self.filter.is_some()
    }

    fn sessions(&mut self) -> Vec<Session> {
        self.groups.iter().map(Group::session).collect()
    }

    fn act(&mut self, action: Action) -> Result<Option<String>, String> {
        let result = self.command(action).map_err(|(code, message)| {
            self.last["error"] = json!(code);
            message.to_string()
        });
        // 写盘失败不撤销已发出的命令；下一次 tick 重试。
        let _ = self.publish(true);
        result
    }

    fn tick(&mut self) -> Result<(), String> {
        let mut warnings = Vec::new();
        while let Ok(event) = self.rx.try_recv() {
            if let Some(message) = self.event(event) {
                warnings.push(message);
            }
        }
        if self.publish(true).is_err() && !self.write_warning {
            self.write_warning = true;
            warnings.push("无法写入托盘状态文件。".into());
        }
        if warnings.is_empty() {
            Ok(())
        } else {
            Err(warnings.join("\n\n"))
        }
    }

    fn shutdown(&mut self) {
        let mut warnings = Vec::new();
        // 全部先发关闭，再用一个总时限等待；不按窗口个数串行累加。
        self.groups.iter_mut().for_each(Group::close);
        let deadline = Instant::now() + Duration::from_secs(12);
        while !self.groups.is_empty() {
            match self
                .rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(event) => {
                    if let Some(message) = self.event(event) {
                        warnings.push(message);
                    }
                }
                Err(_) => {
                    warnings.push(
                        "仍有浮窗未确认退出。若原窗口未显示，请重新打开托盘重试恢复。".into(),
                    );
                    break;
                }
            }
        }
        let error = (!warnings.is_empty()).then_some("exit_unconfirmed");
        self.last = json!({"action":"exit","error":error});
        self.dirty = true;
        if self.publish(false).is_err() && !self.write_warning {
            warnings.push("无法更新托盘状态文件。".into());
        }
        if !warnings.is_empty() {
            tray_ui::alert(&warnings.join("\n\n"));
        }
    }
}

fn main() -> ExitCode {
    let result = Tray::new().and_then(|mut tray| {
        tray_ui::run(&mut tray).map_err(|e| {
            if e.code == 183 {
                "托盘正在运行，请从已有图标打开。".to_owned()
            } else {
                format!("无法启动托盘：{} ({:#X})", e.operation, e.code)
            }
        })
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            tray_ui::alert(&message);
            ExitCode::FAILURE
        }
    }
}

#[test]
fn status_retries_a_blocked_replace_without_repeating_the_warning() {
    let mut tray = Tray::new().unwrap();
    // 测试专用目录占住目标文件名；状态写入被拒绝，解除后无需新的 UI 操作。
    let sandbox = env::current_exe()
        .unwrap()
        .with_file_name(format!("status-test-{}", process::id()));
    fs::create_dir(&sandbox).unwrap();
    tray.path = sandbox.join("test.json");
    fs::create_dir(&tray.path).unwrap();
    assert!(tray.tick().is_err());
    assert!(tray.dirty && tray.tick().is_ok());
    assert!(tray.dirty);
    fs::remove_dir(&tray.path).unwrap();
    tray.tick().unwrap();
    assert!(!tray.dirty && !tray.write_warning);
    let value: Value = serde_json::from_slice(&fs::read(&tray.path).unwrap()).unwrap();
    assert_eq!(value["pid"], process::id());
    fs::remove_file(&tray.path).unwrap();
    fs::remove_dir(sandbox).unwrap();
}
