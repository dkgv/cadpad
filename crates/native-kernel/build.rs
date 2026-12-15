//! Build the OCCT worker when a kernel is available. The source tree is always
//! checked; machines without OCCT still build the Rust workspace and skip
//! native geometry tests instead of silently substituting Python.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

const LIBS: &[&str] = &[
    "TKernel",
    "TKMath",
    "TKG2d",
    "TKG3d",
    "TKGeomBase",
    "TKGeomAlgo",
    "TKBRep",
    "TKTopAlgo",
    "TKPrim",
    "TKBO",
    "TKBool",
    "TKFillet",
    "TKOffset",
    "TKShHealing",
    "TKMesh",
    "TKXSBase",
    "TKDE",
    "TKDESTEP",
    "TKDESTL",
    "TKXCAF",
    "TKCAF",
    "TKLCAF",
    "TKCDF",
    "TKService",
];
const VERSION: &str = "7.8.1";

fn run(command: &mut Command) -> Option<String> {
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn locate(repo: &Path) -> Option<(PathBuf, PathBuf)> {
    let include = std::env::var_os("OCCT_INCLUDE_DIR")
        .map(PathBuf::from)
        .filter(|path| path.join("BRepPrimAPI_MakeBox.hxx").is_file())
        .or_else(|| {
            let path = repo.join("target/occt/install/include/opencascade");
            path.join("BRepPrimAPI_MakeBox.hxx")
                .is_file()
                .then_some(path)
        })
        .or_else(|| {
            let path = repo.join("target/occt/include");
            path.join("BRepPrimAPI_MakeBox.hxx")
                .is_file()
                .then_some(path)
        });
    let lib = std::env::var_os("OCCT_LIB_DIR")
        .map(PathBuf::from)
        .filter(|path| path.join(format!("libTKernel.{VERSION}.dylib")).is_file())
        .or_else(|| {
            let path = repo.join("target/occt/install/lib");
            path.join(format!("libTKernel.{VERSION}.dylib"))
                .is_file()
                .then_some(path)
        })
        .or_else(|| {
            let path = repo.join(".venv/lib/python3.12/site-packages/OCP/.dylibs");
            path.join(format!("libTKernel.{VERSION}.dylib"))
                .is_file()
                .then_some(path)
        });
    Some((include?, lib?))
}

fn dylib(lib: &Path, name: &str) -> PathBuf {
    lib.join(format!("lib{name}.{VERSION}.dylib"))
}

fn dependencies(binary: &Path) -> Vec<PathBuf> {
    let Some(text) = run(Command::new("otool").arg("-L").arg(binary)) else {
        return Vec::new();
    };
    text.lines()
        .skip(1)
        .filter_map(|line| line.trim().split(" (").next())
        .map(PathBuf::from)
        .collect()
}

fn relocate(output: &Path, binary: &Path, lib: &Path, names: &[&str]) {
    let directory = output.join("occt");
    std::fs::create_dir_all(&directory).expect("native worker library directory");
    let resolve = |name: &str| -> PathBuf {
        let path = lib.join(name);
        path.canonicalize().unwrap_or(path)
    };
    // Copy the closure of linked libraries. Symlinked version names resolve to
    // one real file, so a toolkit is never loaded twice.
    let mut pending: Vec<PathBuf> = names
        .iter()
        .map(|name| resolve(&format!("lib{name}.{VERSION}.dylib")))
        .collect();
    let mut copied: BTreeSet<PathBuf> = BTreeSet::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    while let Some(path) = pending.pop() {
        if !path.is_file() || copied.contains(&path) {
            continue;
        }
        let target = directory.join(path.file_name().unwrap());
        std::fs::copy(&path, &target).expect("copy OCCT library");
        copied.insert(path.clone());
        for dependency in dependencies(&path) {
            let name = dependency
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if seen.insert(name.clone()) {
                let candidate = resolve(&name);
                if candidate.is_file() {
                    pending.push(candidate);
                }
            }
        }
    }
    for dependency in dependencies(binary) {
        seen.insert(
            dependency
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        );
    }
    // Resolve every referenced version alias to the one bundled real file.
    let real: BTreeSet<String> = copied
        .iter()
        .filter_map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .collect();
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    for name in seen {
        let candidate = resolve(&name);
        if let Some(real_name) = candidate
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            && real.contains(&real_name)
        {
            aliases.insert(name, real_name);
        }
    }
    for path in copied
        .iter()
        .map(|path| directory.join(path.file_name().unwrap()))
        .chain([binary.to_path_buf()])
    {
        let target = path.clone();
        let _ = run(Command::new("install_name_tool")
            .arg("-id")
            .arg(format!(
                "@loader_path/{}",
                target.file_name().unwrap().to_string_lossy()
            ))
            .arg(&target));
        for dependency in dependencies(&target) {
            let name = dependency
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned();
            let Some(real_name) = aliases.get(&name) else {
                continue;
            };
            let prefix = if target == binary {
                "@loader_path/occt/"
            } else {
                "@loader_path/"
            };
            let _ = run(Command::new("install_name_tool")
                .arg("-change")
                .arg(dependency.to_string_lossy().as_ref())
                .arg(format!("{prefix}{real_name}"))
                .arg(&target));
        }
    }
    // Editing load commands invalidates the ad-hoc signature; the kernel kills
    // unsigned modified Mach-O files. Re-sign every bundled binary in place.
    for path in copied
        .iter()
        .map(|path| directory.join(path.file_name().unwrap()))
        .chain([binary.to_path_buf()])
    {
        let _ = run(Command::new("codesign")
            .arg("-f")
            .arg("-s")
            .arg("-")
            .arg(&path));
    }
}

fn main() {
    println!("cargo:rerun-if-changed=native/worker.cpp");
    println!("cargo:rerun-if-changed=../../vendor/nlohmann/json.hpp");
    println!("cargo:rerun-if-env-changed=OCCT_INCLUDE_DIR");
    println!("cargo:rerun-if-env-changed=OCCT_LIB_DIR");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo = manifest.parent().unwrap().parent().unwrap();
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        println!("cargo:warning=OCCT native worker currently targets macOS");
        return;
    }
    let Some((include, lib)) = locate(repo) else {
        println!(
            "cargo:warning=OCCT headers or libraries were not found; native geometry tests are skipped"
        );
        return;
    };
    let worker = out.join("cadpad-native-worker");
    let json_include = repo.join("vendor");
    let mut command = Command::new("clang++");
    command
        .arg("-std=c++17")
        .arg("-O2")
        .arg("-Wno-deprecated-declarations")
        .arg("-isystem")
        .arg(&include)
        .arg("-I")
        .arg(&json_include)
        .arg(manifest.join("native/worker.cpp"))
        .arg("-o")
        .arg(&worker)
        .arg(format!("-Wl,-rpath,{}", lib.display()))
        // install_name_tool needs room to replace @rpath references with the
        // relocatable @loader_path paths during bundling.
        .arg("-Wl,-headerpad_max_install_names");
    for name in LIBS {
        command.arg(dylib(&lib, name));
    }
    let status = command.status().expect("run clang++ for native worker");
    if !status.success() {
        panic!("OCCT native worker failed to compile");
    }
    relocate(&out, &worker, &lib, LIBS);
    println!(
        "cargo:rustc-env=CADPAD_NATIVE_WORKER_PATH={}",
        worker.display()
    );
    println!("cargo:rustc-env=CADPAD_OCCT_VERSION={VERSION}");
    let mut map = BTreeMap::new();
    map.insert("version", VERSION);
    let _ = map;
}
