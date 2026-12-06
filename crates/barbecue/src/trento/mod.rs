// SPDX-FileCopyrightText: SUSE LLC
// SPDX-License-Identifier: GPL-3.0-or-later

//! The one client of the Trento web and wanda APIs. The stack commands and the test runner
//! share it.

mod client;
pub mod env;

pub use client::{Deregistration, OperationTarget, Trento};
