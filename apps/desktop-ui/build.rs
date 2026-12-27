#[path = "../../crates/desktop-protocol/schema.rs"]
mod schema;
use schema::{rust_name, variant};
use std::{env, fs, path::PathBuf};
fn mapped_rows(kind: &str) -> String {
    match kind {
        "int" | "bool" | "float" | "length" => "rows.to_vec()".into(),
        "string" => "rows.iter().map(|v|v.as_str().into()).collect::<Vec<_>>()".into(),
        kind => format!(
            "rows.iter().map(convert_{}).collect::<Vec<_>>()",
            rust_name(kind)
        ),
    }
}
fn convert(kind: &str, value: &str) -> String {
    match kind {
        "string" => format!("{value}.as_str().into()"),
        "int" | "bool" | "float" | "length" => value.into(),
        kind if kind.starts_with('[') => {
            let inner = &kind[1..kind.len() - 1];
            let rows = mapped_rows(inner);
            format!("{value}.with_rows(|rows|slint::ModelRc::new(slint::VecModel::from({rows})))")
        }
        kind => format!("convert_{}(&{value})", rust_name(kind)),
    }
}
fn equal(kind: &str, left: &str, right: &str) -> String {
    match kind {
        "string" => format!("{left}.as_str()=={right}.as_str()"),
        "int" | "bool" | "float" | "length" => format!("{left}=={right}"),
        kind if kind.starts_with('[') => {
            let inner = &kind[1..kind.len() - 1];
            format!(
                "{right}.with_rows(|rows|equal_rows(&{left},rows,{}))",
                equal_row(inner)
            )
        }
        kind => format!("same_{}(&{left},&{right})", rust_name(kind)),
    }
}
fn equal_row(kind: &str) -> String {
    match kind {
        "int" | "bool" | "float" | "length" => "PartialEq::eq".into(),
        "string" => "|left,right|left.as_str()==right.as_str()".into(),
        kind => format!("same_{}", rust_name(kind)),
    }
}
fn convert_row(kind: &str) -> String {
    match kind {
        "int" | "bool" | "float" | "length" => "Clone::clone".into(),
        "string" => "|value|value.as_str().into()".into(),
        kind => format!("convert_{}", rust_name(kind)),
    }
}
fn main() {
    windows_icon();
    let state = "../../crates/client-ui/ui/state.slint";
    let models = "../../crates/client-ui/ui/models.slint";
    println!("cargo:rerun-if-changed={state}");
    println!("cargo:rerun-if-changed={models}");
    let schema = schema::read(state, models);
    let mut code = String::new();
    for (struct_name, fields) in &schema.structs {
        code += &format!(
            "#[allow(non_snake_case)]fn convert_{}(value:&wire::{struct_name})->ui::{struct_name} {{ui::{struct_name}{{",
            rust_name(struct_name)
        );
        for (name, kind) in fields {
            let field = rust_name(name);
            let expression = format!("value.{field}");
            let converted = if struct_name == "GroupItem" && field == "nodes" {
                "Default::default()".into()
            } else {
                convert(kind, &expression)
            };
            code += &format!("{field}:{converted},");
        }
        code += "}}\n";
        let comparisons: Vec<_> = fields
            .iter()
            .filter(|(field, _)| struct_name != "GroupItem" || field != "nodes")
            .map(|(name, kind)| {
                let field = rust_name(name);
                equal(kind, &format!("left.{field}"), &format!("right.{field}"))
            })
            .collect();
        code += &format!(
            "#[allow(non_snake_case)]fn same_{}(left:&ui::{struct_name},right:&wire::{struct_name})->bool{{{}}}\n",
            rust_name(struct_name),
            comparisons.join("&&")
        );
    }
    code += "pub fn intent(value:ui::Intent)->wire::Intent {match value{";
    for name in &schema.intents {
        let name = variant(name);
        code += &format!("ui::Intent::{name}=>wire::Intent::{name},");
    }
    code += "}}\npub fn apply(frame:&wire::Frame,data:&ui::UiData<'_>,models:&mut ui::models::ViewModels){";
    let roots = [
        "groups",
        "profiles",
        "connections",
        "rules",
        "logs",
        "categories",
        "site-results",
        "claude-results",
    ];
    for (name, kind, _) in &schema.properties {
        let _validated = schema::wire_type(kind);
        if name.starts_with("scroll-") {
            continue;
        }
        let field = rust_name(name);
        if roots.contains(&name.as_str()) {
            if name == "groups" {
                code += "frame.groups.with_rows(|rows|groups(models,rows));";
            } else {
                let row_type = &kind[1..kind.len() - 1];
                code += &format!(
                    "frame.{field}.with_rows(|rows|ui::models::reconcile_with(&models.{field},rows,same_{kind},convert_{kind}));",
                    kind = rust_name(row_type)
                );
            }
        } else if kind.starts_with('[') {
            let inner = &kind[1..kind.len() - 1];
            code += &format!(
                "frame.{field}.with_rows(|rows|data.set_{field}(list(data.get_{field}(),rows,{},{})));\n",
                equal_row(inner),
                convert_row(inner)
            );
        } else if kind == "string" {
            code += &format!(
                "if data.get_{field}().as_str()!=frame.{field}.as_str(){{data.set_{field}(frame.{field}.as_str().into());}}"
            );
        } else {
            code += &format!(
                "if data.get_{field}()!=frame.{field}{{data.set_{field}(frame.{field});}}"
            );
        }
        code.push('\n');
    }
    code += "}\n";
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("bridge.rs"),
        code,
    )
    .unwrap();
}

fn windows_icon() {
    use std::process::Command;
    println!("cargo:rerun-if-changed=../../resources/icons/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let icon = root
        .join("../../resources/icons/app.ico")
        .display()
        .to_string()
        .replace('\\', "/");
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let source = out.join("app.rc");
    fs::write(
        &source,
        format!(
            "1 ICON \"{icon}\"\n1 VERSIONINFO\nFILETYPE 1\nBEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904B0\"\n  BEGIN\n   VALUE \"CompanyName\", \"Rust Clash\\0\"\n   VALUE \"FileDescription\", \"Rust Clash UI\\0\"\n   VALUE \"FileVersion\", \"{version}\\0\"\n   VALUE \"ProductName\", \"Rust Clash\\0\"\n   VALUE \"ProductVersion\", \"{version}\\0\"\n   VALUE \"OriginalFilename\", \"Rust Clash UI.exe\\0\"\n  END\n END\n BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x0409, 1200\n END\nEND\n"
        ),
    )
    .unwrap();
    let resource = out.join("app.res");
    let compiler = std::env::var_os("RC").map(PathBuf::from).unwrap_or_else(|| {
        if Command::new("rc.exe").arg("/?").output().is_ok() {
            return "rc.exe".into();
        }
        let sdk = std::env::var_os("WindowsSdkDir")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                PathBuf::from(
                    std::env::var_os("ProgramFiles(x86)")
                        .expect("Windows SDK location unavailable"),
                )
                .join("Windows Kits/10")
            });
        let mut versions: Vec<_> = fs::read_dir(sdk.join("bin"))
            .expect("Windows SDK is required")
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("x64/rc.exe"))
            .filter(|path| path.is_file())
            .collect();
        versions.sort();
        versions.pop().expect("Windows SDK rc.exe is required")
    });
    let status = Command::new(compiler)
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg(&source)
        .status()
        .expect("Windows SDK resource compiler unavailable");
    assert!(status.success(), "Windows icon resource compilation failed");
    println!(
        "cargo:rustc-link-arg-bin=clash-desktop-ui={}",
        resource.display()
    );
}
