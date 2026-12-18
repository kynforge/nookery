//! Every message round-trips through a frame, and the version handshake.

use nookery_core::model::{Category, IconSize, NookKind, NookTint, Settings, SortOrder};
use nookery_ipc::{
    Command, FetchReply, Gradient, Look, Mismatch, NookChange, NookColour, NookSummary, OldNooks,
    Outcome, PROTOCOL, SettingChange, Status, TidyPlan, ToMain, ToUi, UpdateState, UpdateStatus,
    WindowRequest, check_hello, read_frame, write_frame,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::json;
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
    Look::ALL
}

fn all_gradients() -> [Gradient; 5] {
    Gradient::ALL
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
        NookChange::Unknown,
    ];
    changes.extend(all_looks().map(NookChange::Look));
    changes.extend(all_gradients().map(|g| NookChange::Colour(NookColour::Gradient(g))));
    for tint in NookTint::ALL {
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
        Command::Tidy { plan: 0 },
        Command::Tidy { plan: u64::MAX },
        Command::UndoTidy,
        Command::ReleaseEverything,
        Command::OpenNookFolder { id: id() },
        Command::SetSetting(SettingChange::QuickHide(false)),
        Command::SetSetting(SettingChange::KeepTidy(true)),
        Command::SetSetting(SettingChange::CheckForUpdates(false)),
        Command::SetSetting(SettingChange::Unknown),
        Command::ToggleHidden,
        Command::Exit,
        Command::OpenDataFolder,
        Command::OpenLogFolder,
        Command::Welcomed,
        Command::SetStartWithWindows(true),
        Command::SetStartWithWindows(false),
        Command::CheckForUpdatesNow,
        Command::RestartToUpdate,
        Command::BringNooksOver,
        Command::ShowLeftovers,
        Command::Unknown,
    ];
    commands.extend(all_looks().map(Command::ApplyLookToAll));
    commands.extend(all_looks().map(|l| Command::SetSetting(SettingChange::DefaultLook(l))));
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
        sort_rules: Vec::new(),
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
            id: u64::MAX,
        },
        version: "0.2.0-dev+ünï".into(),
        start_with_windows: None,
        old_nooks: None,
        update: Some(Box::new(UpdateStatus {
            checked_at: Some(u64::MAX),
            state: UpdateState::Ready {
                version: "1.1.0".into(),
                notes: vec!["ü".into()],
            },
        })),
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
        Outcome::Unknown,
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
    full.settings.default_look = Look::Minimal;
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
        id: 0,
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

fn read_one<T: DeserializeOwned>(json: &serde_json::Value) -> std::io::Result<Option<T>> {
    let body = serde_json::to_vec(json).unwrap();
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend(body);
    read_frame(&mut Cursor::new(bytes))
}

/// `Hello` and `Close` never change, whatever the protocol: they are how two builds find out
/// they differ. If this test fails, put them back.
#[test]
fn hello_and_close_have_fixed_json() {
    let to_ui = serde_json::to_value(ToUi::Hello {
        protocol: 7,
        version: "0.2.0".into(),
    })
    .unwrap();
    assert_eq!(
        to_ui,
        json!({"type": "Hello", "Protocol": 7, "Version": "0.2.0"})
    );
    let to_main = serde_json::to_value(ToMain::Hello { protocol: 7 }).unwrap();
    assert_eq!(to_main, json!({"type": "Hello", "Protocol": 7}));
    assert_eq!(
        serde_json::to_value(ToUi::Close).unwrap(),
        json!({"type": "Close"})
    );
}

#[test]
fn unknown_fields_are_ignored_and_missing_ones_take_their_defaults() {
    let got: ToUi = read_one(&json!({
        "type": "Status",
        "FromTheFuture": {"deep": [1, 2]},
        "Loose": 4,
        "Nooks": [{"Id": "n1", "Title": "Stuff", "Sparkle": true}],
        "Tidy": {"Loose": 4, "Extra": null},
        "OldNooks": {"Leftovers": 3},
    }))
    .unwrap()
    .unwrap();
    let ToUi::Status(status) = got else {
        panic!("not a Status")
    };
    assert_eq!(status.loose, 4);
    assert_eq!(status.start_with_windows, None);
    assert_eq!(status.settings, Settings::default());
    assert_eq!(
        status.tidy,
        TidyPlan {
            rows: vec![],
            loose: 4,
            shared: 0,
            id: 0
        }
    );
    assert_eq!(
        status.old_nooks,
        Some(OldNooks {
            leftovers: 3,
            ..OldNooks::default()
        })
    );
    let nook = &status.nooks[0];
    assert_eq!((nook.id.as_str(), nook.title.as_str()), ("n1", "Stuff"));
    assert_eq!(nook.folder, None);
    assert_eq!(nook.collects, None);
    assert_eq!(nook.look, Look::Fluent);
    assert_eq!(nook.colour, NookColour::Solid(NookTint::None));

    // Unknown fields on a message and inside a command, too.
    let got: ToMain = read_one(&json!({
        "type": "Command", "Seq": 2, "Urgent": true,
        "Command": {"RenameNook": {"Id": "n1", "Title": "T", "Why": "x"}},
    }))
    .unwrap()
    .unwrap();
    assert_eq!(
        got,
        ToMain::Command {
            seq: 2,
            command: Command::RenameNook {
                id: "n1".into(),
                title: "T".into()
            }
        }
    );
}

#[test]
fn unknown_values_read_as_their_fallbacks() {
    let nook = |look: serde_json::Value, colour: serde_json::Value| -> NookSummary {
        serde_json::from_value(json!({"Id": "n", "Look": look, "Colour": colour})).unwrap()
    };
    let n = nook(json!("Holo"), json!({"Gradient": "Rainbow"}));
    assert_eq!((n.look, n.colour), (Look::Fluent, NookColour::default()));
    let n = nook(json!(3), json!({"Solid": "Plaid"}));
    assert_eq!((n.look, n.colour), (Look::Fluent, NookColour::default()));
    let n = nook(json!("Neon"), json!({"Sparkles": 1}));
    assert_eq!((n.look, n.colour), (Look::Neon, NookColour::default()));
    let n = nook(json!("Glass"), json!({"Gradient": "Ember"}));
    assert_eq!(
        (n.look, n.colour),
        (Look::Glass, NookColour::Gradient(Gradient::Ember))
    );

    let cases: [(serde_json::Value, ToMain); 5] = [
        (
            json!({"type": "Command", "Seq": 1, "Command": "Teleport"}),
            ToMain::Command {
                seq: 1,
                command: Command::Unknown,
            },
        ),
        (
            json!({"type": "Command", "Seq": 1, "Command": {"SetSetting": "Sparkle"}}),
            ToMain::Command {
                seq: 1,
                command: Command::SetSetting(SettingChange::Unknown),
            },
        ),
        (
            json!({"type": "Command", "Seq": 1, "Command": {"SetSetting": {"DefaultLook": "Holo"}}}),
            ToMain::Command {
                seq: 1,
                command: Command::SetSetting(SettingChange::DefaultLook(Look::Fluent)),
            },
        ),
        (
            json!({"type": "Command", "Seq": 1, "Command": {"ApplyLookToAll": "Holo"}}),
            ToMain::Command {
                seq: 1,
                command: Command::ApplyLookToAll(Look::Fluent),
            },
        ),
        (
            json!({"type": "Command", "Seq": 1, "Command": {"SetNook": {"Id": "n", "Change": "Wobble"}}}),
            ToMain::Command {
                seq: 1,
                command: Command::SetNook {
                    id: "n".into(),
                    change: NookChange::Unknown,
                },
            },
        ),
    ];
    for (json, want) in cases {
        assert_eq!(read_one::<ToMain>(&json).unwrap(), Some(want), "{json}");
    }

    let got: ToUi = read_one(&json!({"type": "Outcome", "Seq": 4, "Outcome": "Exploded"}))
        .unwrap()
        .unwrap();
    assert_eq!(
        got,
        ToUi::Outcome {
            seq: 4,
            outcome: Outcome::Unknown
        }
    );
    let got: ToUi = read_one(&json!({"type": "Open", "Window": "Store"}))
        .unwrap()
        .unwrap();
    assert_eq!(
        got,
        ToUi::Open {
            window: WindowRequest::Unknown
        }
    );
}

const PLANTED: &str = "C:\\Users\\Secret\\Desktop\\Plans.docx";

#[test]
fn errors_never_quote_the_body() {
    let planted = PLANTED.to_owned();
    for json in [
        json!({"type": "Hello", "Protocol": planted}),
        json!({"type": "Command", "Seq": 1, "Command": {"RenameNook": {"Id": 5, "Title": planted}}}),
        json!({"type": "Command", "Seq": 1, "Command": {planted.clone(): {"Title": planted}}}),
        json!({"type": "Command", "Seq": planted, "Command": "Exit"}),
        json!({"type": "Log", "Message": [planted], "Code": null}),
    ] {
        let err = read_one::<ToMain>(&json).unwrap_err();
        let text = format!("{err} {err:?}");
        assert!(!text.contains("Secret"), "{text}");
        assert!(text.contains("another version"), "{text}");
    }
    // Not JSON at all, with the path in it.
    let mut body = b"{\"type\": \"Log\", ".to_vec();
    body.extend(planted.as_bytes());
    let mut bytes = (body.len() as u32).to_le_bytes().to_vec();
    bytes.extend(body);
    let err = read_frame::<ToMain>(&mut Cursor::new(bytes)).unwrap_err();
    let text = format!("{err} {err:?}");
    assert!(!text.contains("Secret"), "{text}");
    assert!(text.contains("unreadable"), "{text}");
}

#[test]
fn debug_never_prints_a_title_or_folder() {
    let mut s = status(vec![summary(NookKind::Folder)]);
    s.nooks[0].title = "Secret plans".into();
    s.nooks[0].folder = Some("C:\\Users\\Secret".into());
    let messages = [
        format!("{:?}", ToUi::Status(s)),
        format!(
            "{:?}",
            ToMain::Command {
                seq: 1,
                command: Command::RenameNook {
                    id: "n".into(),
                    title: "Secret plans".into()
                }
            }
        ),
        format!(
            "{:?}",
            Command::SetNook {
                id: "n".into(),
                change: NookChange::Title("Secret plans".into())
            }
        ),
    ];
    for text in messages {
        assert!(!text.contains("Secret"), "{text}");
        assert!(text.contains("chars>"), "{text}");
    }
}

#[test]
fn kinds_name_the_message_and_nothing_else() {
    let rename = Command::RenameNook {
        id: "n".into(),
        title: "Secret".into(),
    };
    assert_eq!(rename.kind(), "RenameNook");
    assert_eq!(
        ToMain::Command {
            seq: 1,
            command: rename
        }
        .kind(),
        "Command"
    );
    assert_eq!(ToUi::Status(status(vec![])).kind(), "Status");
    for command in all_commands() {
        assert!(!command.kind().is_empty());
        assert!(format!("{command:?}").starts_with(command.kind()));
    }
}

#[test]
fn tidy_echoes_the_plans_id_and_a_bare_tidy_is_refused() {
    const { assert!(PROTOCOL >= 2, "Tidy changed shape in protocol 2") };
    assert!(PROTOCOL >= 3, "updates came in protocol 3");
    assert_eq!(PROTOCOL, 4, "auto-sort rules and Find came in protocol 4");
    let json = serde_json::to_value(Command::Tidy { plan: 42 }).unwrap();
    assert_eq!(json, serde_json::json!({"Tidy": {"Plan": 42}}));
    let back: Command = serde_json::from_value(json).unwrap();
    assert_eq!(back, Command::Tidy { plan: 42 });
    // Protocol 1's bare Tidy carried no plan: not read as one.
    assert!(serde_json::from_str::<Command>(r#""Tidy""#).is_err());
    // The id comes from the main process and goes back as it came.
    let plan: TidyPlan =
        serde_json::from_str(r#"{"Id": 18446744073709551615, "Loose": 2}"#).unwrap();
    assert_eq!(plan.id, u64::MAX);
    assert_eq!(serde_json::to_value(&plan).unwrap()["Id"], u64::MAX);
}

#[test]
fn every_update_state_round_trips_and_an_unknown_one_reads_as_unknown() {
    for state in [
        UpdateState::Idle,
        UpdateState::Checking,
        UpdateState::Ready {
            version: "1.1.0".into(),
            notes: vec![],
        },
        UpdateState::Failed { code: 12007 },
        UpdateState::ApplyFailed { code: 5 },
        UpdateState::NotInstalled,
        UpdateState::Unknown,
    ] {
        round_trip(&UpdateStatus {
            checked_at: None,
            state,
        });
    }
    let odd: UpdateStatus = serde_json::from_str(r#"{"State":"Dozing"}"#).unwrap();
    assert_eq!(odd.state, UpdateState::Unknown);
    let empty: Status = serde_json::from_str("{}").unwrap();
    assert_eq!(empty.update, None);
}

#[test]
fn the_fetch_processs_answers_read_back() {
    let answers = [
        FetchReply::UpToDate,
        FetchReply::Ready {
            version: "1.1.0".into(),
            notes: vec!["Faster".into(), "ü".into()],
            sha256: "ab".repeat(32),
            size: 12_345,
        },
        FetchReply::Failed(12007),
    ];
    for a in answers {
        assert_eq!(FetchReply::parse(&a.to_line()), Some(a.clone()), "{a:?}");
    }
    assert_eq!(FetchReply::UpToDate.to_line(), r#"{"UpToDate":true}"#);
    assert_eq!(
        FetchReply::parse(r#"{"Ready":"1.1.0","Notes":["a"],"Sha256":"00","Size":7}"#),
        Some(FetchReply::Ready {
            version: "1.1.0".into(),
            notes: vec!["a".into()],
            sha256: "00".into(),
            size: 7,
        })
    );
    for junk in [
        "",
        "nonsense",
        "{}",
        r#"{"Failed":"x"}"#,
        r#"{"UpToDate":false}"#,
        r#"{"Ready":"1.1.0","Notes":["a"]}"#,
    ] {
        assert_eq!(FetchReply::parse(junk), None, "{junk}");
    }
}
