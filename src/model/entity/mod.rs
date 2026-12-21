//! SeaORM entities: the persistent shape of the Model layer.
//!
//! Entities describe rows only. Tables, constraints and indexes come exclusively from
//! `crate::model::migration`; business rules live in the sibling service modules.

pub mod account;
pub mod artifact;
pub mod build;
pub mod diagnostic;
pub mod invitation;
pub mod project;
pub mod project_file;
pub mod project_member;
pub mod revision;
pub mod revision_file;
pub mod session;
