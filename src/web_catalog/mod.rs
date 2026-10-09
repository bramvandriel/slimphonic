//! The "Web" Browser tab's plugin catalogue: a curated, embedded manifest of
//! open-source plugins and everything that checks it. `plans/20261009.WebPluginCatalog.md`
//! has the design; this tree grows one file per unit of its work order.

// Nothing consumes the manifest until the install and UI units land.
#![allow(dead_code)]

pub(crate) mod archive;
pub(crate) mod download;
pub(crate) mod format;
pub(crate) mod github;
pub(crate) mod images;
pub(crate) mod install;
pub(crate) mod manifest;
pub(crate) mod probe;
pub(crate) mod tools;
pub(crate) mod worker;

#[cfg(test)]
mod archive_tests;
#[cfg(test)]
mod github_tests;
#[cfg(test)]
mod image_tests;
#[cfg(test)]
pub(crate) mod install_tests;
#[cfg(test)]
mod probe_tests;
#[cfg(test)]
pub(crate) mod tools_tests;
