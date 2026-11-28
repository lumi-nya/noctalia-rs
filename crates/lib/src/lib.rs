pub mod api;
pub mod bridge;
pub mod bytes;
pub mod callback;
pub mod cli;
pub mod clock;
pub mod codegen;
pub mod context;
pub mod coroutine;
pub mod events;
pub mod handles;
pub mod json;
pub mod manifest;
pub mod ops;
pub mod query;
pub mod rng;
pub mod state;
pub mod timer;
pub mod ui;
pub use bytes::{ByteBuf, Bytes, Utf8Text};
pub use callback::{Action, Callback};
pub use cli::run;
pub use clock::{ClockBudget, os_clock, unix_seconds};
pub use context::{Context, FileInfo, Parts};
pub use coroutine::{
    Coroutine, Poll as CoroutinePoll, run_budgeted, yield_now, yield_value,
};
pub use events::{
    ActionPayload, ActivatePayload, AudioSpectrumPayload, DesktopWidgetEvent,
    ExitPayload, FramePayload, HostCallbackPayload, HoverPayload, IpcPayload,
    KeyPayload, LauncherEvent, LayerEvent, OpenPayload, PanelEvent,
    ScrollPayload, SearchPayload, ServiceEvent, ShortcutEvent, SourcePayload,
    WidgetEvent,
};
pub use handles::{HttpHandle, HttpStreamHandle, RunHandle, StateWatchHandle};
pub use json::{Array, Json, NullValueError, Object};
pub use manifest::{
    Entry, EntryConfig, EntryKind, ExclusiveZone, LauncherCategory,
    LayerConfig, Meta, MetaBuilder, MetaReady, NeedId, NeedName, NeedVersion,
    NumberConfig, Plugin, Setting, SettingKind,
};
pub use rng::LuauRng;
use std::error::Error;
use std::result::Result as StdResult;
pub use timer::{IntervalHandle, TimerHandle};
pub use ui::{NodeProps, Props};

pub use noctalia_rs_macros::{Config, State, entry, luau, native};
pub use ops::Op;
pub use serde_json::Value;
pub use state::State;

pub type Result<T> = StdResult<T, Box<dyn Error>>;
