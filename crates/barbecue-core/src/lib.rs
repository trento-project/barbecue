// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Model, patches, identity, rules and rendering for the barbecue fake agents.

pub mod actions;
pub mod agent;
pub mod api;
pub mod crypt;
pub mod deferred;
pub mod identity;
pub mod model;
pub mod patch;
pub mod render;
pub mod rules;
pub mod scenario;
pub mod surface;
pub mod xml;

pub use anyhow::{Error, Result};
