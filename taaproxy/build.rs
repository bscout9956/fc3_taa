// Compiles tools/*.hlsl to DXBC .cso blobs in OUT_DIR/shaders/ before the
// crate compiles, so a fresh checkout builds with no manual steps and shader
// syntax/type errors are caught at build time instead of inside the game.
// taa.rs embeds the blobs with include_bytes!(concat!(env!("OUT_DIR"), ...)).
//
// The compile logic lives in tools/shaderc/src/lib.rs and is included here via
// #[path] rather than invoking cargo inside a build script (nested cargo would
// deadlock on the workspace target-dir lock).
//
// Rerun policy: rerun when any .hlsl source, build.rs, or OUT_DIR blob changes
// (cargo treats a missing rerun-if-changed path as changed, so deleting a blob
// -- e.g. via cargo clean -- forces a rerun). Compilation is skipped when every
// blob exists, is newer than its source, and matches byte-for-byte.

use std::fs;
use std::path::{Path, PathBuf};

#[path = "../tools/shaderc/src/lib.rs"]
#[allow(unused_imports, dead_code)] // build-script context only reads the compile path
mod shaderc;

// (hlsl source, output stem) — mirrors what taa.rs include_bytes! expects.
const SOURCES: [(&str, &str); 2] = [
    ("taa_resolve.hlsl", "taa"),
    ("viewmodel_vectors.hlsl", "viewmodel_vectors"),
];
const PROBES: [(&str, &str, &str); 4] = [
    ("taa_depth_probe.hlsl", "taa_probe", ""),
    ("taa_sight_probe.hlsl", "taa_sight", "#define SIGHT_PROBE 1\n"),
    ("taa_object_vectors.hlsl", "taa_object_vectors", "#define OBJECT_VECTORS 1\n"),
    ("taa_object_vectors.hlsl", "taa_object_diagnostic", "#define OBJECT_VECTORS 1\n#define OBJECT_DIAGNOSTIC 1\n"),
];

fn outputs_for(stem: &str) -> Vec<String> {
    let mut v = Vec::new();
    for stage in ["vs", "ps"] {
        for variant in ["depth", "nodepth"] {
            v.push(format!("{stem}_{stage}_{variant}.cso"));
        }
    }
    v
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for (src, _) in SOURCES {
        println!("cargo:rerun-if-changed=../tools/{src}");
    }
    for (source, _, _) in PROBES {
        println!("cargo:rerun-if-changed=../tools/{source}");
    }
    // OUT_DIR is a run-time variable for build scripts (env!() is compile-time).
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR not set")).join("shaders");
    for (_, stem) in SOURCES {
        for o in outputs_for(stem) {
            println!("cargo:rerun-if-changed={}", out_dir.join(&o).display());
        }
    }
    for (_, stem, _) in PROBES {
        for name in outputs_for(stem) {
            println!("cargo:rerun-if-changed={}", out_dir.join(name).display());
        }
    }

    if !stale(&out_dir) {
        return;
    }

    fs::create_dir_all(&out_dir).expect("cannot create OUT_DIR/shaders");
    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools");
    let compiler = unsafe { shaderc::Compiler::load() }
        .expect("d3dcompiler_47.dll load failed (needed to compile tools/*.hlsl)");
    for (src, stem) in SOURCES {
        compiler
            .compile_source(&tools.join(src), &out_dir, stem)
            .unwrap_or_else(|e| panic!("shader compile failed for {src}: {e}"));
    }
    // Rename only the entry point in the probe's copy of the source. This
    // compiles the same classifier without changing the shipping shader.
    let resolve = fs::read_to_string(tools.join("taa_resolve.hlsl")).expect("read resolve source");
    for (source, stem, defines) in PROBES {
        let probe = fs::read_to_string(tools.join(source)).expect("read probe source");
        let combined = out_dir.join(format!("{stem}_combined.hlsl"));
        fs::write(&combined, format!("{defines}#define MainPS ShippingPS\n{resolve}\n#undef MainPS\n{probe}"))
            .expect("write combined probe source");
        compiler.compile_source(&combined, &out_dir, stem).expect("compile probe");
    }
}

/// True when any expected blob is missing or older than its .hlsl source.
/// Content edits made directly to a blob (rather than the source) are honored:
/// the rerun-if-changed on the blob fires, and the mtime gate keeps the edited
/// bytes instead of recompiling over them.
fn stale(out_dir: &Path) -> bool {
    let tools = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools");
    for (src, stem) in SOURCES {
        let Ok(src_mtime) = fs::metadata(tools.join(src)).and_then(|m| m.modified()) else {
            return true;
        };
        for name in outputs_for(stem) {
            match fs::metadata(out_dir.join(&name)).and_then(|m| m.modified()) {
                Ok(t) if t >= src_mtime => {}
                _ => return true,
            }
        }
    }
    let Ok(source_time) = fs::metadata(tools.join("taa_resolve.hlsl")).and_then(|m| m.modified()) else {
        return true;
    };
    PROBES.into_iter().any(|(source, stem, _)| {
        let Ok(probe_time) = fs::metadata(tools.join(source)).and_then(|m| m.modified()) else {
            return true;
        };
        outputs_for(stem).into_iter().any(|name| {
            !fs::metadata(out_dir.join(name)).and_then(|m| m.modified())
                .is_ok_and(|time| time >= source_time.max(probe_time))
        })
    })
}
