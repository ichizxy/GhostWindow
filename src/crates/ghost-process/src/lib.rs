//! 每个进程实例只创建一个控制器。租约代表本工具持有的一次挂起。
use ghost_core::{Detach, FreezePermit, ProcessKey, ProcessSession, Target, ViewId};
use std::time::Instant;

pub trait SuspendBackend {
    type Lease;
    type Error;
    /// 执行前再次核验进程身份及保护策略，拒绝已由外部挂起的目标。
    fn acquire(&mut self, key: ProcessKey) -> Result<Self::Lease, Self::Error>;
    /// 只撤销自己的挂起。失败时租约仍有效，可重试。
    fn release(&mut self, lease: &mut Self::Lease) -> Result<(), Self::Error>;
}

pub struct Controller<B: SuspendBackend> {
    session: ProcessSession,
    backend: B,
    lease: Option<B::Lease>,
}

impl<B: SuspendBackend> Controller<B> {
    pub fn new(key: ProcessKey, backend: B) -> Self {
        Self {
            session: ProcessSession::new(key),
            backend,
            lease: None,
        }
    }
    pub fn owns_suspend(&self) -> bool {
        self.lease.is_some()
    }
    pub fn session(&self) -> &ProcessSession {
        &self.session
    }
    pub fn session_mut(&mut self) -> &mut ProcessSession {
        &mut self.session
    }
    /// 仅最后一个视图需要恢复源窗口；唤醒失败时保留原映射以便重试。
    pub fn detach(&mut self, id: ViewId) -> Result<Detach, B::Error> {
        if self
            .session
            .sources()
            .values()
            .any(|s| s.views().len() == 1 && s.views().contains_key(&id))
        {
            self.wake()?;
        }
        Ok(self.session.detach(id))
    }
    pub fn update(&mut self, now: Instant, permit: FreezePermit) -> Result<(), B::Error> {
        self.reconcile(self.session.target(now, permit))
    }
    /// 在解除接管、恢复源窗口前调用。失败时不得丢弃会话与停放记录。
    pub fn wake(&mut self) -> Result<(), B::Error> {
        self.reconcile(Target::Running)
    }
    fn reconcile(&mut self, target: Target) -> Result<(), B::Error> {
        match (target, &mut self.lease) {
            (Target::Suspended, None) => {
                self.lease = Some(self.backend.acquire(self.session.key())?)
            }
            (Target::Running, Some(lease)) => {
                self.backend.release(lease)?;
                self.lease = None;
            }
            _ => {}
        }
        Ok(())
    }
}
impl<B: SuspendBackend> Drop for Controller<B> {
    fn drop(&mut self) {
        let _ = self.reconcile(Target::Running);
    }
}
