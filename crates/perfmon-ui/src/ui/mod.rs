//! The native window, drawn with Direct2D and DirectWrite.

mod add_dialog;
mod alerts_dialog;
mod app;
#[allow(unsafe_code)]
mod canvas;
mod geometry;
mod graph;
mod histogram;
mod inspector;
mod legend;
mod palette;
mod raster;
mod replay;
mod report;
mod schedule_dialog;
mod series;
mod set_dialog;
mod sidebar;
mod stream_dialog;
mod summary;
mod theme;
mod widgets;
#[allow(unsafe_code)]
mod window;

use std::{
    error::Error,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
};

use crate::profile::Profile;
use geometry::Color;
use perfmon_export::StreamConfig;

pub struct Options {
    pub profile: Profile,
    pub metrics: Option<SocketAddr>,
    /// Where to stream samples from the start.
    pub stream: Option<StreamConfig>,
    /// Where a server started from the window listens.
    pub bind: IpAddr,
    /// A log to replay at once.
    pub log: Option<PathBuf>,
    /// Draw on the graphics card instead of the processor.
    pub hardware: bool,
}

/// What a view asks the app to do. Series are named by their key.
enum Action {
    /// Selects the series, or deselects it when it was selected.
    Select(String),
    Focus(String),
    SetVisible(String, bool),
    PickColor(String),
    SetScale(String, Option<f64>),
    Remove(String),
    /// Shows processes at a moment, or the latest ones.
    Pin(Option<f64>),
}

pub fn run(options: Options) -> Result<(), Box<dyn Error>> {
    window::run(options)
}

/// The colour as saved in profiles.
fn rgb(color: Color) -> crate::profile::Rgb {
    crate::profile::Rgb([color.r, color.g, color.b])
}
