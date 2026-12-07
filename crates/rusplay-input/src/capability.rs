#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Keyboard,
    Pointer,
    PointerAbsolute,
    Button,
    Scroll,
    Touch,
}
