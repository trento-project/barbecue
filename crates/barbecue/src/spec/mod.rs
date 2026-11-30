// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The Given/When/Then runner behind `barbecue test`.
//!
//! A spec describes a situation (`given`), an event (`when`) and the outcome (`then`). The
//! runner resets the controller with the spec's own salt, so the fake hosts take new
//! identities, and asserts against a real Trento Server and the controller.

pub mod model;
pub mod report;
pub mod run;
pub mod steps;
