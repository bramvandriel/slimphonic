//! The "Web" Browser tab's plugin catalogue: a curated, embedded manifest of
//! open-source plugins and everything that checks it. `plans/20261009.WebPluginCatalog.md`
//! has the design; this tree grows one file per unit of its work order.

// Nothing consumes the manifest until the install and UI units land.
#![allow(dead_code)]

pub(crate) mod manifest;
pub(crate) mod probe;
pub(crate) mod tools;

#[cfg(test)]
mod probe_tests;
#[cfg(test)]
mod tools_tests;
