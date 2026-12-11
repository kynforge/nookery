use nookery_core::model::{
    Gradient, Look, Nook, TRANSPARENCY_MAX, TRANSPARENCY_STEP, normalize_transparency,
};

fn nook_with(extra: &str) -> Nook {
    let json = format!(
        r#"{{ "Id": "x", "Title": "T",
             "Placement": {{ "DisplayId": "D",
                            "DisplayBounds": {{ "X": 0, "Y": 0, "Width": 10, "Height": 10 }},
                            "Rect": {{ "X": 1, "Y": 2, "Width": 3, "Height": 4 }} }}
             {extra} }}"#
    );
    serde_json::from_str(&json).unwrap()
}

#[test]
fn a_nook_without_appearance_fields_is_fluent_with_no_gradient_and_opaque() {
    let n = nook_with("");
    assert_eq!(
        (n.look, n.gradient, n.transparency),
        (Look::Fluent, None, 0)
    );
}

#[test]
fn unknown_looks_and_gradients_read_as_the_defaults() {
    let n = nook_with(r#", "Look": "Holo", "Gradient": "Rainbow", "Transparency": 250"#);
    assert_eq!(
        (n.look, n.gradient, n.transparency),
        (Look::Fluent, None, 90)
    );

    let n = nook_with(r#", "Look": null, "Gradient": null, "Transparency": null"#);
    assert_eq!(
        (n.look, n.gradient, n.transparency),
        (Look::Fluent, None, 0)
    );

    let n = nook_with(r#", "Look": [1], "Gradient": 3, "Transparency": { "A": 1 }"#);
    assert_eq!(
        (n.look, n.gradient, n.transparency),
        (Look::Fluent, None, 0)
    );
}

#[test]
fn known_looks_and_gradients_read_by_name() {
    let n = nook_with(r#", "Look": "Minimal", "Gradient": "DeepSpace", "Transparency": 45"#);
    assert_eq!(
        (n.look, n.gradient, n.transparency),
        (Look::Minimal, Some(Gradient::DeepSpace), 45)
    );
}

#[test]
fn transparency_is_clamped_and_rounded_to_the_nearest_step() {
    for (json, want) in [
        ("33", 35),
        ("32", 30),
        ("32.5", 35),
        ("37.4", 35),
        ("-20", 0),
        ("0", 0),
        ("90", 90),
        ("91", 90),
        ("250", 90),
        ("1e300", 90),
        ("2", 0),
        ("3", 5),
    ] {
        let n = nook_with(&format!(r#", "Transparency": {json}"#));
        assert_eq!(n.transparency, want, "{json}");
    }
}

#[test]
fn normalize_transparency_always_gives_a_step_in_range() {
    for v in [
        -1e9,
        -0.1,
        0.0,
        1.0,
        2.49,
        2.5,
        44.0,
        89.9,
        92.6,
        1e9,
        f64::NAN,
        f64::INFINITY,
    ] {
        let t = normalize_transparency(v);
        assert!(
            t <= TRANSPARENCY_MAX && t.is_multiple_of(TRANSPARENCY_STEP),
            "{v} gave {t}"
        );
    }
    assert_eq!(normalize_transparency(f64::NAN), 0);
}

#[test]
fn set_transparency_normalises_every_value() {
    let mut n = nook_with("");
    for (v, want) in [
        (33.0, 35),
        (-5.0, 0),
        (250.0, 90),
        (f64::NAN, 0),
        (45.0, 45),
    ] {
        n.set_transparency(v);
        assert_eq!(n.transparency, want, "{v}");
    }
    assert_eq!(nook_with("").with_transparency(61.0).transparency, 60);
}

#[test]
fn a_stray_transparency_is_written_normalised() {
    let mut n = nook_with("");
    n.transparency = 33;
    assert_eq!(serde_json::to_value(&n).unwrap()["Transparency"], 35);
    n.transparency = 200;
    assert_eq!(serde_json::to_value(&n).unwrap()["Transparency"], 90);
    n.transparency = 2;
    assert!(
        serde_json::to_value(&n)
            .unwrap()
            .get("Transparency")
            .is_none()
    );
}
