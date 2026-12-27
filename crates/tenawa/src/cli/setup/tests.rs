//! Tests of `tenawa setup`, by what they are about.

use super::super::testing::{process, run_line};
use super::*;
use std::io::Cursor;
use tenawa_setup::LoaderProblem;

mod questions;
mod report;
mod service;
