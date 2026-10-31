//! The `SlimphonicApp` state groups: one struct per concern, so a change to
//! takes or the computer keyboard reads one small file, not the app struct.

mod computer_keys;
mod dialogs;
mod renames;
mod takes;

pub(crate) use computer_keys::ComputerKeys;
pub(crate) use dialogs::Dialogs;
pub(crate) use renames::Renames;
pub(crate) use takes::Takes;
