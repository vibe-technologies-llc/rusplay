mod area;
mod desktop;
mod injector;
mod mapping;
mod touch;
mod vigem;

pub use self::{
    area::{AbsoluteArea, DesktopRect},
    injector::SendInputInjector,
    vigem::{ViGEmGamepads, ViGEmRequest, ViGEmTarget},
};
