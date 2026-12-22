//! 一个源一条父子管道。子进程独占写入；父只在确认子进程退出后，按同一租约抢救。
use crate::{PlatformError, WindowSnapshot};
use serde::{Deserialize, Serialize};
use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::{ChildStdin, Command, Stdio},
    ptr::null_mut,
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{Pipes::*, Threading::*},
};

mod record;
mod shell;
pub(crate) use record::ParkingMarker;
use record::Record;
pub use record::recover_parking;
use shell::Shell;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParkingExit {
    Restored,
    SourceGone,
    Activated,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
enum Fault {
    Channel(u32),
    Identity(u32),
    Unsupported,
    Foreground,
    Busy,
    Record(u32),
    Style(u32),
    Taskbar(u32),
    Recovery(u32),
}

type Result<T> = std::result::Result<T, Fault>;

impl From<Fault> for PlatformError {
    fn from(fault: Fault) -> Self {
        let (operation, code) = match fault {
            Fault::Channel(code) => ("parking.watchdog", code),
            Fault::Identity(code) => ("parking.identity", code),
            Fault::Unsupported => ("parking.unsupported", ERROR_NOT_SUPPORTED),
            Fault::Foreground => ("parking.foreground", ERROR_BUSY),
            Fault::Busy => ("parking.busy", ERROR_BUSY),
            Fault::Record(code) => ("parking.record", code),
            Fault::Style(code) => ("parking.style", code),
            Fault::Taskbar(code) => ("parking.taskbar", code),
            Fault::Recovery(code) => ("parking.recovery", code),
        };
        Self { operation, code }
    }
}

fn code(e: io::Error) -> u32 {
    e.raw_os_error().unwrap_or(ERROR_INVALID_DATA as i32) as u32
}

fn channel(e: io::Error) -> Fault {
    Fault::Channel(code(e))
}

#[derive(Debug, Serialize, Deserialize)]
enum Reply {
    Ready,
    Finished(Result<ParkingExit>),
}

fn read<T: serde::de::DeserializeOwned>(reader: &mut impl BufRead) -> Result<T> {
    let mut bytes = Vec::new();
    reader
        .take(4096)
        .read_until(b'\n', &mut bytes)
        .map_err(channel)?;
    if bytes.last() != Some(&b'\n') {
        return Err(Fault::Channel(ERROR_BROKEN_PIPE));
    }
    serde_json::from_slice(&bytes).map_err(|_| Fault::Channel(ERROR_INVALID_DATA))
}

fn write(writer: &mut impl Write, value: &impl Serialize) -> Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(|_| Fault::Channel(ERROR_WRITE_FAULT))?;
    writer
        .write_all(b"\n")
        .and_then(|_| writer.flush())
        .map_err(channel)
}

pub struct ParkingLease {
    pid: u32,
    pub(crate) marker: ParkingMarker,
    // 关闭写端即请求还原；进程崩溃则看护另有父进程句柄可等，不只依赖管道 EOF。
    control: ChildStdin,
    replies: Receiver<Reply>,
}

const WAIT: Duration = Duration::from_secs(4);

fn unconfirmed(error: Fault) -> Fault {
    Fault::Recovery(PlatformError::from(error).code)
}

fn receive(replies: &Receiver<Reply>, wait: Duration) -> Result<Reply> {
    replies.recv_timeout(wait).map_err(|e| match e {
        mpsc::RecvTimeoutError::Timeout => Fault::Channel(ERROR_TIMEOUT),
        mpsc::RecvTimeoutError::Disconnected => Fault::Channel(ERROR_BROKEN_PIPE),
    })
}

fn closed(replies: &Receiver<Reply>, wait: Duration) -> Result<ParkingExit> {
    let deadline = Instant::now() + wait;
    loop {
        match receive(replies, deadline.saturating_duration_since(Instant::now()))
            .map_err(unconfirmed)?
        {
            Reply::Ready => continue, // 超时取消与迟到的 Ready 交错，不能当成已还原。
            Reply::Finished(result) => return result,
        }
    }
}

fn confirm_start<T>(
    control: T,
    sent: Result<()>,
    replies: &Receiver<Reply>,
    wait: Duration,
) -> Result<T> {
    match sent.and_then(|_| receive(replies, wait)) {
        Ok(Reply::Ready) => Ok(control),
        Ok(Reply::Finished(Err(e))) => Err(e),
        Ok(Reply::Finished(Ok(_))) => Err(Fault::Channel(ERROR_CANCELLED)),
        Err(e) => {
            drop(control);
            closed(replies, wait)?;
            Err(e)
        }
    }
}

impl ParkingLease {
    pub fn start(
        source: &WindowSnapshot,
        generation: u64,
    ) -> std::result::Result<Self, PlatformError> {
        Self::start_notified(source, generation, || {})
    }

    pub fn start_notified(
        source: &WindowSnapshot,
        generation: u64,
        finished: impl FnOnce() + Send + 'static,
    ) -> std::result::Result<Self, PlatformError> {
        let request = Record::new(source, generation)?;
        let exe = env::current_exe()
            .map_err(channel)?
            .with_file_name("ghost-watchdog.exe");
        let mut child = Command::new(exe)
            .arg("--watch")
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(channel)?;
        let pid = child.id();
        let mut control = child.stdin.take().unwrap();
        let mut data = BufReader::new(child.stdout.take().unwrap());
        let (tx, replies) = mpsc::sync_channel(2);
        let backup = request.clone();
        thread::Builder::new()
            .name("parking-recovery".into())
            .spawn(move || {
                let response = match read(&mut data) {
                    Ok(Reply::Ready) => {
                        let _ = tx.send(Reply::Ready);
                        read(&mut data)
                    }
                    first => first,
                };
                let exit = match child.wait() {
                    Ok(status) => match response {
                        Ok(Reply::Finished(result)) if result.is_err() || status.success() => {
                            result
                        }
                        _ => backup
                            .rescue()
                            .map_err(unconfirmed)
                            .and(Err(Fault::Channel(ERROR_BROKEN_PIPE))),
                    },
                    Err(e) => Err(unconfirmed(channel(e))),
                };
                let _ = tx.send(Reply::Finished(exit));
                finished();
            })
            .map_err(channel)?;
        let sent = write(&mut control, &request);
        let control = confirm_start(control, sent, &replies, WAIT)?;
        Ok(Self {
            pid,
            marker: request.marker(),
            control,
            replies,
        })
    }

    pub fn watchdog_pid(&self) -> u32 {
        self.pid
    }

    pub fn finish(self) -> std::result::Result<ParkingExit, PlatformError> {
        drop(self.control);
        closed(&self.replies, WAIT).map_err(Into::into)
    }
}

/// 受管预览仅接受同目录托盘进程创建的匿名管道。
pub fn verify_tray_parent() -> std::result::Result<(), PlatformError> {
    parent(
        env::current_exe()
            .map_err(channel)?
            .with_file_name("ghost-tray.exe"),
    )
    .map(drop)
    .map_err(|err| PlatformError {
        operation: "tray.parent",
        code: PlatformError::from(err).code,
    })
}

// --watch 及受管预览共用管道身份核验。监护另外持有预览进程句柄，直到释放租约。
fn parent(expected: PathBuf) -> Result<OwnedHandle> {
    let mut pid = 0;
    let pipe = io::stdin().as_raw_handle();
    // SAFETY: 标准输入在本次调用期间有效；成功打开的只读进程句柄由 OwnedHandle 接管。
    unsafe {
        if GetNamedPipeServerProcessId(pipe, &mut pid) == 0 || pid == 0 {
            return Err(Fault::Channel(ERROR_ACCESS_DENIED));
        }
        let raw = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        );
        if raw.is_null() {
            return Err(Fault::Channel(GetLastError()));
        }
        let parent = OwnedHandle::from_raw_handle(raw);
        let mut path = [0u16; 32768];
        let mut len = path.len() as u32;
        if QueryFullProcessImageNameW(raw, 0, path.as_mut_ptr(), &mut len) == 0 {
            return Err(Fault::Channel(GetLastError()));
        }
        use std::os::windows::ffi::OsStringExt;
        let actual = PathBuf::from(std::ffi::OsString::from_wide(&path[..len as usize]));
        if actual.canonicalize().map_err(channel)? != expected.canonicalize().map_err(channel)? {
            return Err(Fault::Channel(ERROR_ACCESS_DENIED));
        }
        Ok(parent)
    }
}

fn requested_stop(parent: &OwnedHandle) -> bool {
    // SAFETY: 只查询父进程与管道，不取走数据；关闭、异常或协议外写入均按解除处理。
    unsafe {
        let mut pending = 0;
        WaitForSingleObject(parent.as_raw_handle(), 0) != WAIT_TIMEOUT
            || PeekNamedPipe(
                io::stdin().as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut pending,
                null_mut(),
            ) == 0
            || pending != 0
    }
}

fn run() -> Result<ParkingExit> {
    let parent = parent(
        env::current_exe()
            .map_err(channel)?
            .with_file_name("ghost.exe"),
    )?;
    let record: Record = read(&mut io::stdin().lock())?;
    let _guard = record.claim()?;
    record.check()?;
    let shell = Shell::new()?;
    if requested_stop(&parent) {
        return Ok(ParkingExit::Restored);
    }
    record.save()?;
    let initial = match record.reserve(|| requested_stop(&parent)) {
        Ok(Some(style)) => style,
        other => {
            // 尚未落下任何窗口标记，也未改动窗口；取消或拒绝时只清自己的预写记录。
            record.discard()?;
            return other.map(|_| ParkingExit::Restored);
        }
    };
    let result = (|| {
        if requested_stop(&parent) {
            return Ok(ParkingExit::Restored);
        }
        record.park(initial)?;
        if let Err(e) = write(&mut io::stdout().lock(), &Reply::Ready) {
            return if requested_stop(&parent) {
                Ok(ParkingExit::Restored)
            } else {
                Err(e)
            };
        }
        while !requested_stop(&parent) {
            if let Some(reason) = record.change()? {
                return Ok(reason);
            }
            if shell.wait(&parent)? {
                record.hide_tab()?;
            }
        }
        Ok(ParkingExit::Restored)
    })();
    // 任何半途失败（含对端未收到 Ready）走同一恢复路径；抢救失败优先上报，保留记录。
    let restored = record.restore(true)?;
    result.map(|exit| {
        if restored == ParkingExit::SourceGone {
            restored
        } else {
            exit
        }
    })
}

/// 仅供独立 ghost-watchdog 入口调用。协议只用自身继承的标准管道。
pub fn watch_parking() -> bool {
    let result = run();
    // 父进程已退出时结果无人接收，退出码仍然表达实际恢复结果。
    let _ = write(&mut io::stdout().lock(), &Reply::Finished(result));
    result.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timeout_closes_control_and_waits_past_late_ready_for_rollback() {
        struct Control(mpsc::Sender<Reply>, Option<Result<ParkingExit>>);
        impl Drop for Control {
            fn drop(&mut self) {
                self.0.send(Reply::Ready).unwrap();
                if let Some(result) = self.1 {
                    self.0.send(Reply::Finished(result)).unwrap();
                }
            }
        }
        let run = |reply| {
            let (tx, rx) = mpsc::channel();
            let control = Control(tx.clone(), reply);
            confirm_start(control, Ok(()), &rx, Duration::ZERO)
                .err()
                .unwrap()
        };
        assert_eq!(
            run(Some(Ok(ParkingExit::Restored))),
            Fault::Channel(ERROR_TIMEOUT)
        );
        assert_eq!(run(None), Fault::Recovery(ERROR_TIMEOUT));
        let failed = Fault::Recovery(ERROR_INVALID_STATE);
        assert_eq!(run(Some(Err(failed))), failed);
    }

    #[test]
    fn requests_must_be_framed_and_bounded() {
        let mut bytes = Vec::new();
        write(&mut bytes, &Reply::Ready).unwrap();
        write(&mut bytes, &Reply::Finished(Err(Fault::Foreground))).unwrap();
        let mut stream = &bytes[..];
        assert!(matches!(read(&mut stream), Ok(Reply::Ready)));
        assert!(matches!(
            read(&mut stream),
            Ok(Reply::Finished(Err(Fault::Foreground)))
        ));
        assert!(read::<Reply>(&mut stream).is_err());
        assert!(read::<Reply>(&mut &b"\"Ready\""[..]).is_err());
        assert!(read::<Reply>(&mut &vec![b' '; 4096][..]).is_err());
    }

    #[test]
    fn parent_pipe_and_stop() {
        // 只重启本测试，不创建窗口。验证与看护相同的匿名管道、进程身份和关闭信号。
        let exe = env::current_exe().unwrap();
        const KEY: &str = "GHOST_TEST_PIPE_OWNER";
        if let Ok(pid) = env::var(KEY) {
            let owner = parent(exe).unwrap();
            // SAFETY: 仅查询刚刚核验过的测试父进程。
            assert_eq!(
                unsafe { GetProcessId(owner.as_raw_handle()) }.to_string(),
                pid
            );
            assert!(!requested_stop(&owner));
            write(&mut io::stdout().lock(), &Reply::Ready).unwrap();
            assert_eq!(io::stdin().read(&mut [0u8]).unwrap(), 0);
            assert!(requested_stop(&owner));
            return;
        }
        let mut child = Command::new(exe)
            .args([
                "--exact",
                "parking::tests::parent_pipe_and_stop",
                "--nocapture",
            ])
            .env(KEY, std::process::id().to_string())
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let ready = output
            .by_ref()
            .lines()
            .map_while(std::result::Result::ok)
            .any(|line| line.ends_with("\"Ready\""));
        drop(child.stdin.take());
        let status = child.wait().unwrap();
        assert!(ready && status.success());
    }
}
