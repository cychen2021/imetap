//! Keyboard input that both platforms handle the same way: the Ctrl tap detector, the queue that
//! holds back keys while a double tap is being applied, the run of letters a double tap retypes,
//! and the typing starts. All are pure and fed by the Windows hooks or the macOS event tap.

pub mod hold;
pub mod retype;
pub mod tap;
pub mod typing_start;
