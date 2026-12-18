//! The Windows boundary: everything Nookery asks of the OS goes through this crate.

pub mod autostart;
pub mod child;
pub mod collate;
pub mod desktop_folders;
pub mod desktop_layer;
pub mod displays;
pub mod dragdrop;
pub mod elevated;
pub mod engine;
pub mod fetch;
pub mod hider;
pub mod identity;
pub mod install;
pub mod instance;
#[cfg(feature = "measure")]
pub mod measure;
pub mod menu_repaint;
pub mod nook_window;
pub mod path;
pub mod quick_hide;
pub mod render;
pub mod shell_host;
pub mod stats;
pub mod verify;
pub mod watcher;
