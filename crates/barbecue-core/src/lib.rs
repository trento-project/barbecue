// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! Model, patches, identity, rules and rendering for the barbecue fake agents.

pub mod api;
pub mod identity;
pub mod model;
pub mod patch;
pub mod render;
pub mod rules;
pub mod scenario;
pub mod surface;

pub use anyhow::{Error, Result};
