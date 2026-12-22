//! 兼容性建议不能代替进程安全校验。
use ghost_core::{ProcessKey, SourceId};

#[derive(Debug, Default, Clone, Copy)]
pub struct Capabilities {
    pub parking: bool,
    pub interaction: bool,
    pub suspension: bool,
}

pub trait Adapter {
    fn probe(&self, process: ProcessKey, source: SourceId) -> Capabilities;
}
