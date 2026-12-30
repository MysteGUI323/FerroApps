//! The vault's only owner: where it lives, its settings, reading and saving it safely, and answering
//! the window's and the command line's requests about it.

pub mod config;
pub mod identity;
pub mod proto;
pub mod server;
pub mod service;
pub mod store;
