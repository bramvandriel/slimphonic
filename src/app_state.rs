//! The `SlimphonicApp` state groups: one struct per concern, so a change to
//! takes or the computer keyboard reads one small file, not the app struct.

mod computer_keys;
mod dialogs;
mod perf_readouts;
mod renames;
mod save_state;
mod takes;

pub(crate) use computer_keys::ComputerKeys;
pub(crate) use dialogs::Dialogs;
pub(crate) use perf_readouts::PerfReadouts;
pub(crate) use renames::Renames;
pub(crate) use save_state::SaveState;
pub(crate) use takes::Takes;
