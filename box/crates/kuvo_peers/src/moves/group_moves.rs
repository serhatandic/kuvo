//! The group actor owns its transcript and activity. The move worker uses
//! this port to hold that actor, carry its record, and activate or release it
//! only under the existing move journal's ownership decision.
use super::manifest::Group;
use std::{future::Future, io, pin::Pin};

pub type GroupCall<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

pub struct GroupMove {
    pub name: String,
    pub members: Vec<String>,
    pub held: bool,
    pub review: bool,
    pub last: Option<String>,
}

pub trait GroupMovePort: Send + Sync {
    fn inspect<'a>(&'a self, id: &'a str) -> GroupCall<'a, Option<GroupMove>>;
    fn hold<'a>(&'a self, id: &'a str) -> GroupCall<'a, Group>;
    fn import<'a>(
        &'a self,
        id: &'a str,
        group: Group,
        from: &'a str,
        to: &'a str,
        receipt: &'a str,
    ) -> GroupCall<'a, ()>;
    fn activate<'a>(&'a self, id: &'a str) -> GroupCall<'a, ()>;
    /// False when not here or the import receipt does not belong to this move.
    fn release<'a>(&'a self, id: &'a str, receipt: Option<&'a str>) -> GroupCall<'a, bool>;
    fn has_bot(&self, id: &str) -> bool;
}
