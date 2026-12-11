//! Every message round-trips through a frame, and the version handshake.

use nookery_core::model::{Category, IconSize, NookKind, NookTint, Settings, SortOrder};
use nookery_ipc::{
    Command, Gradient, Look, Mismatch, NookChange, NookColour, NookSummary, OldNooks, Outcome,
    PROTOCOL, Status, TidyPlan, ToMain, ToUi, WindowRequest, check_hello, read_frame, write_frame,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt::Debug;
use std::io::Cursor;

fn round_trip<T: Serialize + DeserializeOwned + PartialEq + Debug>(message: &T) {
    let mut out = Vec::new();
    write_frame(&mut out, message).unwrap();
    let mut r = Cursor::new(out);
    let back: T = read_frame(&mut r).unwrap().expect("one frame");
    assert_eq!(&back, message);
    assert!(read_frame::<T>(&mut r).unwrap().is_none());
}

const TITLE: &str = "Ünïcödé 🗂️ 書類 «nook» \"quoted\" \\ back\nline";

fn all_looks() -> [Look; 4] {
    [Look::Fluent, Look::Glass, Look::Neon, Look::Minimal]
}

fn all_gradients() -> [Gradient; 5] {
    [
        Gradient::Aurora,
        Gradient::Cyber,
        Gradient::Ember,
        Gradient::DeepSpace,
        Gradient::Matrix,
    ]
}

fn all_changes() -> Vec<NookChange> {
    let mut changes = vec![
        NookChange::Title(TITLE.into()),
        NookChange::Title(String::new()),
        NookChange::Transparency(0),
        NookChange::Transparency(u8::MAX),
        NookChange::RolledUp(true),
        NookChange::RolledUp(false),
        NookChange::Collects(None),
        NookChange::Collects(Some(Category::Installers)),
    ];
    changes.extend(all_looks().map(NookChange::Look));
    changes.extend(all_gradients().map(|g| NookChange::Colour(NookColour::Gradient(g))));
    for tint in [
        NookTint::None,
        NookTint::Blue,
        NookTint::Green,
        NookTint::Amber,
        NookTint::Rose,
        NookTint::Violet,
    ] {
        changes.push(NookChange::Colour(NookColour::Solid(tint)));
    }
    changes.extend([IconSize::Small, IconSize::Medium, IconSize::Large].map(NookChange::IconSize));
    changes.extend(
        [
            SortOrder::Manual,
            SortOrder::Name,
            SortOrder::Type,
            SortOrder::DateModified,
        ]
        .map(NookChange::Sort),
    );
    changes
}

// `..Settings::default()` keeps this building when Settings gains a field (DefaultLook).
#[allow(clippy::needless_update)]
fn all_commands() -> Vec<Command> {
    let id = || "a1b2c3".to_owned();
    let mut commands = vec![
        Command::NewNook,
        Command::NewFolderView,
        Command::RenameNook {
            id: id(),
            title: TITLE.into(),
        },
        Command::DeleteNook { id: id() },
        Command::DeleteNookNow { id: String::new() },
        Command::OpenTidy,
        Command::Tidy,
        Command::UndoTidy,
        Command::ReleaseEverything,
        Command::SetSettings(Settings::default()),
        Command::SetSettings(Settings {
            quick_hide: false,
            keep_tidy: false,
            has_welcomed: true,
            auto_start_decided: true,
            check_for_updates: false,
            ..Settings::default()
        }),
        Command::ToggleHidden,
        Command::Exit,
        Command::OpenDataFolder,
        Command::OpenLogFolder,
        Command::Welcomed,
        Command::SetStartWithWindows(true),
        Command::SetStartWithWindows(false),
        Command::BringNooksOver,
        Command::ShowLeftovers,
    ];
    commands.extend(all_looks().map(Command::ApplyLookToAll));
    commands.extend(
        all_changes()
            .into_iter()
            .map(|change| Command::SetNook { id: id(), change }),
    );
    commands
}

fn summary(kind: NookKind) -> NookSummary {
    NookSummary {
        id: "f00d".into(),
        title: TITLE.into(),
        kind,
        items: usize::MAX,
        folder: (kind == NookKind::Folder).then(|| "C:\\Users\\Ünï\\Desktop\\Stuff".into()),
        collects: Some(Category::Pictures),
        rolled_up: true,
        look: Look::Neon,
        colour: NookColour::Gradient(Gradient::DeepSpace),
        transparency: 90,
        icon_size: IconSize::Large,
        sort: SortOrder::DateModified,
    }
}

fn status(nooks: Vec<NookSummary>) -> Status {
    Status {
        nooks,
        claimed: usize::MAX,
        loose: 0,
        shared_loose: usize::MAX,
        stuck: 1,
        settings: Settings::default(),
        shows_hidden_files: true,
        nooks_hidden: false,
        can_undo: true,
        tidy: TidyPlan {
            rows: vec![(Category::Apps, usize::MAX), (Category::Other, 0)],
            loose: 7,
            shared: 2,
        },
        version: "0.2.0-dev+ünï".into(),
        start_with_windows: None,
        old_nooks: None,
    }
}

#[test]
fn every_command_round_trips() {
    for command in all_commands() {
        round_trip(&command);
        round_trip(&ToMain::Command {
            seq: u32::MAX,
            command,
        });
    }
}

#[test]
fn every_nook_change_round_trips() {
    for change in all_changes() {
        round_trip(&change);
    }
}

#[test]
fn every_to_main_message_round_trips() {
    for message in [
        ToMain::Hello { protocol: PROTOCOL },
        ToMain::Hello { protocol: u32::MAX },
        ToMain::Command {
            seq: 0,
            command: Command::Exit,
        },
        ToMain::Log {
            message: "window failed".into(),
            code: Some(u32::MAX),
        },
        ToMain::Log {
            message: String::new(),
            code: None,
        },
        ToMain::Unknown,
    ] {
        round_trip(&message);
    }
}

#[test]
fn every_outcome_round_trips() {
    for outcome in [
        Outcome::Done,
        Outcome::Started,
        Outcome::NothingToDo,
        Outcome::NoUndo,
        Outcome::SharedStayPut,
        Outcome::NotAllBack,
        Outcome::Refused("not in this build yet".into()),
        Outcome::Refused(String::new()),
    ] {
        round_trip(&outcome);
        round_trip(&ToUi::Outcome {
            seq: u32::MAX,
            outcome,
        });
    }
}

#[test]
fn every_to_ui_message_round_trips() {
    let mut full = status(vec![summary(NookKind::Group), summary(NookKind::Folder)]);
    full.start_with_windows = Some(true);
    full.old_nooks = Some(OldNooks {
        import_available: true,
        copy_taken: false,
        leftovers: usize::MAX,
    });
    full.settings.has_welcomed = true;
    for message in [
        ToUi::Hello {
            protocol: PROTOCOL,
            version: "0.2.0".into(),
        },
        ToUi::Status(status(vec![])),
        ToUi::Status(full),
        ToUi::Open {
            window: WindowRequest::Settings { nook: None },
        },
        ToUi::Open {
            window: WindowRequest::Settings {
                nook: Some(TITLE.into()),
            },
        },
        ToUi::Open {
            window: WindowRequest::Welcome,
        },
        ToUi::Open {
            window: WindowRequest::Tidy,
        },
        ToUi::Outcome {
            seq: 1,
            outcome: Outcome::Done,
        },
        ToUi::Close,
        ToUi::Unknown,
    ] {
        round_trip(&message);
    }
}

#[test]
fn an_empty_status_round_trips_on_its_own() {
    let mut empty = status(vec![]);
    empty.tidy = TidyPlan {
        rows: vec![],
        loose: 0,
        shared: 0,
    };
    round_trip(&empty);
}

#[test]
fn every_look_and_gradient_round_trips() {
    for look in all_looks() {
        round_trip(&look);
    }
    for gradient in all_gradients() {
        round_trip(&gradient);
    }
    assert_eq!(Look::default(), Look::Fluent);
}

#[test]
fn fields_are_pascal_case_and_the_tag_is_type() {
    let json = serde_json::to_value(ToMain::Command {
        seq: 3,
        command: Command::RenameNook {
            id: "x".into(),
            title: "y".into(),
        },
    })
    .unwrap();
    assert_eq!(json["type"], "Command");
    assert_eq!(json["Seq"], 3);
    assert_eq!(json["Command"]["RenameNook"]["Title"], "y");

    let json = serde_json::to_value(ToUi::Status(status(vec![summary(NookKind::Group)]))).unwrap();
    assert_eq!(json["type"], "Status");
    assert_eq!(json["SharedLoose"], usize::MAX as u64);
    assert_eq!(json["Nooks"][0]["RolledUp"], true);
    assert_eq!(json["Tidy"]["Rows"][0][0], "Apps");
}

#[test]
fn equal_protocols_pass_the_handshake() {
    assert_eq!(check_hello(PROTOCOL), Ok(()));
}

#[test]
fn any_other_protocol_fails_the_handshake() {
    for theirs in [0, PROTOCOL - 1, PROTOCOL + 1, u32::MAX] {
        if theirs == PROTOCOL {
            continue;
        }
        assert_eq!(
            check_hello(theirs),
            Err(Mismatch {
                ours: PROTOCOL,
                theirs
            })
        );
    }
}
