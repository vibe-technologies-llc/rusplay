#[cfg(all(test, target_os = "linux"))]
mod descriptor_walk;
#[cfg(target_os = "linux")]
mod dualsense;
#[cfg(target_os = "linux")]
mod dualshock4;
#[cfg(target_os = "linux")]
mod hidraw;
#[cfg(target_os = "linux")]
mod model;
mod options;
#[cfg(target_os = "linux")]
mod personality;
#[cfg(target_os = "linux")]
mod physical;
#[cfg(target_os = "linux")]
mod pool;
#[cfg(not(target_os = "linux"))]
mod system;
#[cfg(target_os = "linux")]
mod uhid;
#[cfg(target_os = "linux")]
mod uinput;
#[cfg(target_os = "linux")]
mod xbox360;

pub use self::options::PhysicalOptions;
#[cfg(not(target_os = "linux"))]
pub use self::system::PhysicalGamepads;
#[cfg(target_os = "linux")]
pub use self::{
    personality::{PersonalityFactory, VirtualGamepad, VirtualGamepads},
    physical::PhysicalGamepads,
    pool::{GamepadDevice, GamepadFactory, GamepadPool},
    uhid::UhidGamepad,
    uinput::{UinputFactory, UinputGamepad},
    xbox360::{Report, Xbox360Mapper},
};
