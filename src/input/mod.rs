//! Keyboard input that both platforms handle the same way: the Ctrl tap detector, and the queue
//! that holds back keys while a double tap is being applied. Both are pure and fed by the Windows
//! hooks or the macOS event tap.

pub mod hold;
pub mod tap;
