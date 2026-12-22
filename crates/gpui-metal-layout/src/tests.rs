use super::*;

fn config(names: &[&str]) -> Config {
    Config {
        include_guard: Some("LAYOUT_H".to_owned()),
        language: Language::C,
        no_includes: true,
        export: ExportConfig {
            include: names.iter().map(|s| s.to_string()).collect(),
        },
        enumeration: EnumConfig {
            prefix_with_name: true,
        },
    }
}

fn render(source: &str, names: &[&str]) -> Result<String> {
    layout::generate(&config(names), &[syn::parse_file(source)?])
}

#[repr(C)]
struct Matrix {
    coefficients: [[f32; 3]; 2],
    shift: [i32; 2],
}

#[test]
fn builder_reads_rust_and_preserves_array_dimensions() -> Result<()> {
    let header = Builder::new()
        .with_src(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tests.rs"))
        .with_config(config(&["Matrix"]))
        .generate()?
        .0;
    assert_eq!(std::mem::offset_of!(Matrix, shift), 24);
    assert!(header.starts_with("#ifndef LAYOUT_H\n#define LAYOUT_H\n"));
    assert!(header.contains("float coefficients[2][3];\n  int32_t shift[2];"));
    assert!(header.ends_with("#endif\n"));
    Ok(())
}

#[test]
fn specializes_dependent_structs_and_reuses_their_layouts() -> Result<()> {
    let header = render(
        r#"
        #[repr(C)] struct Frame { bounds: Boxed<Unit>, origin: Pair<Unit>, mask: Pair<f32> }
        #[repr(C)] struct Boxed<P> { first: Pair<P>, last: Pair<P> }
        #[repr(C)] struct Pair<T> { x: T, y: T }
        #[repr(transparent)] struct Unit(i32);
    "#,
        &["Pair", "Frame"],
    )?;
    let mut declarations = header.lines().filter(|line| line.starts_with("typedef"));
    assert_eq!(declarations.next(), Some("typedef int32_t Unit;"));
    assert_eq!(declarations.next(), Some("typedef struct Pair_Unit {"));
    assert_eq!(declarations.next(), Some("typedef struct Boxed_Unit {"));
    assert_eq!(declarations.next(), Some("typedef struct Pair_f32 {"));
    assert_eq!(declarations.next(), Some("typedef struct Frame {"));
    assert_eq!(declarations.next(), None);
    assert!(header.contains("struct Pair_Unit first;\n  struct Pair_Unit last;"));
    Ok(())
}

#[test]
fn emits_constants_newtypes_and_prefixed_slots() -> Result<()> {
    let header = render(
        r#"
        pub const LIMIT: usize = 11;
        #[repr(C)] enum Vertex { Pos = 2, Texture = 7 }
        #[repr(C)] enum Alpha { First = 1 }
        #[repr(C)] struct Index(pub u32);
        #[repr(transparent)] struct Slot(u32);
        impl Slot { pub const INVALID: Self = Self(u32::MAX); }
        #[repr(C)] struct Instance { index: Index, key: Slot, channel: Alpha }
    "#,
        &["Vertex", "Instance"],
    )?;
    assert!(header.contains("#define LIMIT 11"));
    assert!(header.contains("#define Slot_INVALID UINT32_MAX"));
    assert!(header.contains("uint32_t _0;"));
    assert!(header.contains("enum Alpha channel;"));
    assert!(header.contains("Vertex_Pos = 2,\n  Vertex_Texture = 7,"));
    assert!(header.find("Alpha_First = 1,").unwrap() < header.find("Vertex_Pos").unwrap());
    Ok(())
}

#[test]
fn rejects_unknown_or_layout_dependent_rust() {
    for source in [
        "struct Object(f32);",
        "#[repr(C)] #[repr(align(16))] struct Object(f32);",
        "#[repr(C)] struct Object(*const f32);",
        "#[repr(C)] struct Object { #[cfg(test)] hidden: f32 }",
        "#[repr(C)] struct Object([u32; 0]);",
        "#[repr(C)] struct Object(Object);",
        "#[repr(C)] struct Object(Unknown);",
        "#[repr(C)] enum Object { Texture(f32) = 3 }",
        "#[repr(transparent)] struct Object(f32, f32);",
    ] {
        assert!(render(source, &["Object"]).is_err(), "{source}");
    }
}
