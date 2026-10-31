//! The `SlimphonicApp` state groups: one struct per concern, so a change to
//! takes or the computer keyboard reads one small file, not the app struct.

mod computer_keys;
mod takes;

pub(crate) use computer_keys::ComputerKeys;
pub(crate) use takes::Takes;
