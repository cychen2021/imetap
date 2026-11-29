//! Keyboard input that both platforms handle the same way: the Ctrl tap detector, the queue that
//! holds back keys while a double tap is being applied, and the run of letters a double tap
//! retypes. All are pure and fed by the Windows hooks or the macOS event tap.

pub mod hold;
pub mod retype;
pub mod tap;
