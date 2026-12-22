//! 只管理自己创建的 preview。每组的 stdin 是唯一控制端，关管道即关闭整组。
use ghost::Binding;
use ghost_win32::{background_command, tray_ui::Session};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    env,
    io::{self, BufRead, BufReader, Write},
    process::{Child, ChildStdin, Stdio},
    sync::mpsc::Sender,
    thread,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Starting,
    Ready,
    Parking,
    Restoring,
    Closing,
}

#[derive(Serialize)]
pub struct Group {
    pub id: u64,
    pub hwnd: u64,
    pid: u32,
    created_at: String,
    preview_pid: u32,
    select: bool,
    park: bool,
    state: State,
    parked: Option<bool>,
    watchdog_pid: Option<u32>,
    #[serde(skip)]
    control: Option<ChildStdin>,
    #[serde(skip)]
    pub title: String,
}

pub enum Event {
    Changed(u64, Value),
    Closed(u64, Value),
}

// 单个读线程持续排空两条输出，避免多视图的退出报告或运行诊断堵住预览线程。
fn read(id: u64, mut child: Child, stream: io::PipeReader, tx: Sender<Event>) {
    let mut last = None;
    for line in BufReader::new(stream).lines().map_while(Result::ok) {
        if let Ok(data) = serde_json::from_str::<Value>(&line) {
            if data["tray"].is_string() || data["error"] == "duplicate_failed" {
                let _ = tx.send(Event::Changed(id, data));
            } else {
                last = Some(data);
            }
        }
    }
    let ok = child.wait().is_ok_and(|s| s.success());
    let result = match last {
        Some(data) if (ok && data["reason"].is_string()) || (!ok && data["error"].is_string()) => {
            data
        }
        _ => {
            json!({"error":"preview_lost","message":"浮窗意外退出。若原窗口仍未显示，请在托盘重试恢复。"})
        }
    };
    let _ = tx.send(Event::Closed(id, result));
}

impl Group {
    pub fn start(
        source: Binding,
        title: String,
        select: bool,
        park: bool,
        tx: Sender<Event>,
    ) -> io::Result<Self> {
        let exe = env::current_exe()?.with_file_name("ghost.exe");
        let (reader, writer) = io::pipe()?;
        let mut cmd = background_command(&exe);
        cmd.args(["preview", "--hwnd"])
            .arg(source.hwnd.to_string())
            .arg("--json")
            .arg("--tray-source")
            .arg(serde_json::to_string(&source)?);
        if select {
            cmd.arg("--select");
        }
        if park {
            cmd.arg("--park");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .spawn()?;
        let preview_pid = child.id();
        let control = child.stdin.take();
        let id = source.id;
        // 即使线程创建失败，本地写端也会关闭；子预览自行释放所有视图及租约。
        thread::Builder::new()
            .name(format!("tray-preview-{id}"))
            .spawn(move || read(id, child, reader, tx))?;
        Ok(Self {
            id,
            title,
            hwnd: source.hwnd,
            pid: source.pid,
            created_at: source.created_at.to_string(),
            preview_pid,
            select,
            park,
            state: State::Starting,
            parked: None,
            watchdog_pid: None,
            control,
        })
    }

    pub fn session(&self) -> Session {
        Session {
            id: self.id,
            hwnd: self.hwnd,
            title: self.title.clone(),
            starting: self.state == State::Starting,
            can_park: self.state == State::Ready && self.parked == Some(false),
            can_restore: self.state == State::Ready && self.parked == Some(true),
        }
    }

    pub fn update(&mut self, data: &Value) {
        if !data["tray"].is_string() {
            return;
        }
        if self.state != State::Closing {
            self.state = State::Ready;
        }
        self.parked = data["parked"].as_bool();
        self.watchdog_pid = data["watchdog_pid"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok());
    }

    pub fn request(&mut self, park: bool) -> Result<(), (&'static str, &'static str)> {
        if self.state != State::Ready || self.parked != Some(!park) {
            return Err(("stale_action", "浮窗状态已改变，请重新打开菜单。"));
        }
        let byte = if park { ghost::PARK } else { ghost::RESTORE };
        if self
            .control
            .as_mut()
            .is_none_or(|pipe| pipe.write_all(&[byte]).is_err())
        {
            self.close();
            return Err(("tray_channel", "与浮窗的连接已断开。"));
        }
        self.state = if park {
            State::Parking
        } else {
            State::Restoring
        };
        Ok(())
    }

    pub fn close(&mut self) {
        self.control.take();
        self.state = State::Closing;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pending_close_survives_late_watchdog_and_first_frame_replies() {
        let mut group = Group {
            id: 3,
            hwnd: 88,
            pid: 10,
            created_at: "42".into(),
            preview_pid: 12,
            select: true,
            park: true,
            state: State::Starting,
            parked: None,
            watchdog_pid: None,
            title: "不得写入状态的标题".into(),
            control: None,
        };
        assert!(group.session().starting);
        assert_eq!(group.request(false).unwrap_err().0, "stale_action");
        group.update(&json!({"tray":"ready","parked":true,"watchdog_pid":45}));
        assert!(group.session().can_restore);
        assert_eq!(group.watchdog_pid, Some(45));
        group.update(&json!({"tray":"restore","parked":false}));
        assert!(group.session().can_park);
        assert!(!group.session().can_restore);
        group.update(&json!({"tray":"restore","parked":null}));
        assert!(!group.session().can_restore && !group.session().can_park);
        group.close();
        group.update(&json!({"tray":"ready","parked":false}));
        assert!(!group.session().can_park);
        let value = serde_json::to_value(&group).unwrap();
        assert_eq!(value["state"], "closing");
        assert!(value.get("title").is_none());
    }
}
