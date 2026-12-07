mod injector;
mod mapping;
mod portal;

pub use self::{
    injector::{LibeiInjector, LibeiOptions},
    mapping::{
        AbsoluteMapper, AbsoluteTarget, EiRequest, MappedRegion, Region, TargetHandle, translate,
    },
    portal::{PortalInputOptions, PortalStep, PortalStream, RemoteDesktopSession, StartedPortal},
};
pub use crate::Capability;
