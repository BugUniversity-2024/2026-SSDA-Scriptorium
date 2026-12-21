//! Scriptorium: a workspace for writing and typesetting multi-file LaTeX documents.
//!
//! The application follows the Model-View-Controller architecture in one process:
//!
//! - [`model`]: data, persistence and every business rule (projects, files, revisions, the build
//!   queue, the compiler run, diagnostics). It knows nothing about HTTP or HTML.
//! - [`view`]: HTML templates and the presentation structs they render. It never touches the
//!   database.
//! - [`controller`]: HTTP request handlers. They parse input, call the Model and choose the View
//!   (or a redirect). They contain no SQL and no business rules.
//!
//! [`app`] assembles the three with the process runtime (configuration, database, build executor,
//! HTTP server, shutdown order).

pub mod app;
pub mod config;
pub mod controller;
pub mod model;
pub mod view;
