//! Bootstrap tool for staging and installing Rust artifacts. The build-platform
//! jq provides JSON encoding and decoding before any Rust crates are available.
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs, io,
    os::unix::fs::{PermissionsExt, symlink},
    path::{Component, Path, PathBuf},
    process::Command,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const META: &str = "nix-support/meta.json";
const CLOSURE: &str = "nix-support/deps-closure";

fn at<T>(path: &Path, result: io::Result<T>) -> Result<T> {
    Ok(result.map_err(|e| format!("{}: {e}", path.display()))?)
}

fn run(command: &mut Command, path: &Path) -> Result<()> {
    let status = at(path, command.status())?;
    if !status.success() {
        return Err(format!(
            "{}: {:?} failed ({status})",
            path.display(),
            command.get_program()
        )
        .into());
    }
    Ok(())
}

// NUL framing keeps aliases, paths and compiler arguments literal.
fn decode(command: &mut Command) -> Result<Vec<String>> {
    let output = command.output()?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned().into());
    }
    Ok(String::from_utf8(output.stdout)?
        .split_terminator('\0')
        .map(String::from)
        .collect())
}

fn config(json: &str, query: &str) -> Result<Vec<String>> {
    decode(Command::new(env!("JQ")).args([
        "-n",
        "--raw-output0",
        "--argjson",
        "config",
        json,
        query,
    ]))
}

fn relative(name: &str) -> Result<&Path> {
    let path = Path::new(name);
    if name.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("invalid relative path {name:?}").into());
    }
    Ok(path)
}

fn directory(path: &Path) -> Result<()> {
    at(path, fs::create_dir_all(path))?;
    at(
        path,
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)),
    )
}

fn entries(path: &Path) -> Result<Vec<PathBuf>> {
    let mut files = at(path, fs::read_dir(path))?
        .map(|e| Ok(at(path, e)?.path()))
        .collect::<Result<Vec<_>>>()?;
    files.sort();
    Ok(files)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    at(path, fs::read(path))
}

#[derive(Clone, Copy)]
enum Install {
    Copy,
    Move,
    Link,
}

fn install(src: &Path, dst: &Path, mode: Install) -> Result<()> {
    let metadata = at(src, fs::metadata(src))?;
    if metadata.is_dir() && !matches!(mode, Install::Link) {
        if at(src, fs::symlink_metadata(src))?.is_symlink() {
            return Err(format!("directory symlink {}", src.display()).into());
        }
        directory(dst)?;
        for file in entries(src)? {
            install(&file, &dst.join(file.file_name().unwrap()), mode)?;
        }
        return Ok(());
    }
    if !metadata.is_file() && !matches!(mode, Install::Link) {
        return Err(format!("expected regular file {}", src.display()).into());
    }
    if at(dst, dst.try_exists())? {
        if metadata.is_file() && dst.is_file() && read(src)? == read(dst)? {
            return Ok(());
        }
        return Err(format!("conflict copying {} to {}", src.display(), dst.display()).into());
    }
    match mode {
        Install::Link => return at(dst, symlink(at(src, src.canonicalize())?, dst)),
        Install::Move => at(dst, fs::rename(src, dst))?,
        Install::Copy => {
            at(dst, fs::copy(src, dst)).map_err(|e| format!("{} -> {e}", src.display()))?;
        }
    }
    at(
        dst,
        fs::set_permissions(dst, fs::Permissions::from_mode(0o644)),
    )
}

#[derive(Default)]
struct Metadata {
    name: String,
    meta: String,
    lib: String,
    proc_macro: bool,
    links: Vec<String>,
    assets: Vec<String>,
}

fn metadata(paths: &BTreeSet<PathBuf>) -> Result<BTreeMap<PathBuf, Metadata>> {
    let mut files = Vec::new();
    for path in paths {
        let file = path.join(META);
        if at(&file, file.try_exists())? {
            files.push(file);
        } else if !path.join("lib").is_dir() {
            return Err(format!("missing {} (rebuild dependency)", file.display()).into());
        }
    }
    let mut result = BTreeMap::new();
    if files.is_empty() {
        return Ok(result);
    }
    let records = decode(
        Command::new(env!("JQ"))
            .args([
                "--raw-output0",
                r#"
        if .version != 1 then error("unsupported metadata version in " + input_filename) else
        input_filename, .crate, .metaName, .libName, (.procMacro|tostring),
        (.links[] | "l" + .), (.assets[] | "a" + .), "" end
    "#,
            ])
            .args(&files),
    )?;
    let mut fields = records.into_iter();
    for file in files {
        let invalid = || format!("invalid {}", file.display());
        if fields.next().as_deref() != file.to_str() {
            return Err(invalid().into());
        }
        let mut m = Metadata {
            name: fields.next().ok_or_else(invalid)?,
            meta: fields.next().ok_or_else(invalid)?,
            lib: fields.next().ok_or_else(invalid)?,
            proc_macro: fields.next().ok_or_else(invalid)?.parse()?,
            ..Default::default()
        };
        relative(&m.meta)?;
        relative(&m.lib)?;
        loop {
            let field = fields.next().ok_or_else(invalid)?;
            if field.is_empty() {
                break;
            }
            if let Some(link) = field.strip_prefix('l') {
                m.links.push(link.into());
            } else if let Some(asset) = field.strip_prefix('a') {
                relative(asset)?;
                m.assets.push(asset.into());
            } else {
                return Err(invalid().into());
            }
        }
        result.insert(file.parent().unwrap().parent().unwrap().to_owned(), m);
    }
    if fields.next().is_some() {
        return Err("unexpected extra metadata".into());
    }
    Ok(result)
}

fn closure(deps: &[PathBuf]) -> Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    for dep in deps {
        paths.insert(dep.clone());
        let file = dep.join(CLOSURE);
        if at(dep, dep.join(META).try_exists())? {
            paths.extend(
                at(&file, fs::read_to_string(&file))?
                    .lines()
                    .map(PathBuf::from),
            );
        }
    }
    Ok(paths)
}

fn extract(dir: &Path, archives: &[(PathBuf, String)]) -> Result<()> {
    let cores = env::var("NIX_BUILD_CORES")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    // Isolated extraction prevents racing overwrites. Merge in closure order
    // with renames on the same filesystem, keeping at most one batch on disk.
    let scratch = dir.join(format!(".extract-{}", std::process::id()));
    at(&scratch, fs::create_dir(&scratch))?;
    for batch in archives.chunks(cores) {
        let jobs: Vec<_> = batch
            .iter()
            .enumerate()
            .map(|(i, (file, member))| (file, member, scratch.join(i.to_string())))
            .collect();
        std::thread::scope(|scope| -> Result<()> {
            let mut handles = Vec::new();
            for (file, _, dest) in &jobs {
                directory(dest)?;
                handles.push(scope.spawn(move || {
                    run(
                        Command::new("tar")
                            .args(["--zstd", "-xf"])
                            .arg(file)
                            .arg("-C")
                            .arg(dest),
                        file,
                    )
                    .map_err(|e| e.to_string())
                }));
            }
            for handle in handles {
                handle.join().unwrap()?;
            }
            Ok(())
        })?;
        for (file, member, dest) in jobs {
            if !dest.join(member).is_file() {
                return Err(format!("{} missing {member}", file.display()).into());
            }
            install(&dest, dir, Install::Move).map_err(|e| format!("{}: {e}", file.display()))?;
            at(&dest, fs::remove_dir_all(&dest))?;
        }
    }
    at(&scratch, fs::remove_dir(&scratch))
}

fn stage(json: &str, dir: &str, mode: &str, deps: &[PathBuf]) -> Result<()> {
    if !matches!(mode, "meta" | "link") {
        return Err(format!("unknown staging mode {mode}").into());
    }
    let target = Path::new(dir);
    directory(target)?;
    let paths = closure(deps)?;
    let metadata = metadata(&paths)?;
    let mut aliases: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for pair in config(json, "$config[] | .path, (.name // \"\")")?.chunks_exact(2) {
        aliases
            .entry(pair[0].clone().into())
            .or_default()
            .push(pair[1].clone());
    }
    let mut bindings = BTreeMap::new();
    let mut archives = Vec::new();
    for dep in &paths {
        let mut bind = |name: &str, path: PathBuf| -> Result<()> {
            if deps.contains(dep) {
                for alias in aliases
                    .get(dep)
                    .map(Vec::as_slice)
                    .unwrap_or(&[String::new()])
                {
                    let key = if alias.is_empty() { name } else { alias };
                    if let Some(old) = bindings.insert(key.to_owned(), path.clone())
                        && old != path
                    {
                        return Err(format!(
                            "conflicting dependency binding '{key}': {} and {}",
                            old.display(),
                            path.display()
                        )
                        .into());
                    }
                }
            }
            Ok(())
        };
        if let Some(m) = metadata.get(dep) {
            archives.push((dep.join("meta.tar.zst"), m.meta.clone()));
            if mode == "link" && !m.proc_macro {
                archives.push((dep.join("lib.tar.zst"), m.lib.clone()));
            }
            bind(
                &m.name,
                target.join(if mode == "link" { &m.lib } else { &m.meta }),
            )?;
        } else {
            let files = entries(&dep.join("lib"))?;
            for file in &files {
                install(file, &target.join(file.file_name().unwrap()), Install::Link)?;
            }
            let mut seen = BTreeSet::new();
            for ext in ["rlib", "so", "dylib", "rmeta"] {
                for file in &files {
                    if file.extension().and_then(|s| s.to_str()) == Some(ext) {
                        let stem = file
                            .file_stem()
                            .unwrap()
                            .to_str()
                            .ok_or("invalid library name")?;
                        let name = stem
                            .strip_prefix("lib")
                            .unwrap_or(stem)
                            .split(['-', '.'])
                            .next()
                            .unwrap();
                        if seen.insert(name) {
                            bind(name, file.clone())?;
                        }
                    }
                }
            }
        }
    }
    extract(target, &archives)?;
    for (name, path) in bindings {
        print!("extern={name}={}\0", path.display());
    }
    for dep in deps {
        if let Some(m) = metadata.get(dep) {
            for flag in &m.links {
                print!("link={}\0", flag.replace("_deps", dir));
            }
        }
    }
    Ok(())
}

fn native(src: &Path, dst: &Path) -> Result<()> {
    for file in entries(src)? {
        let dest = dst.join(file.file_name().unwrap());
        if at(&file, fs::symlink_metadata(&file))?.is_dir() {
            native(&file, &dest)?;
        } else if matches!(
            file.extension().and_then(|s| s.to_str()),
            Some("a" | "so" | "dylib")
        ) {
            directory(dst)?;
            install(&file, &dest, Install::Copy)?;
        }
    }
    Ok(())
}

fn archive(out: &Path, kind: &str) -> Result<()> {
    let path = out.join(format!("{kind}.tar.zst"));
    run(
        Command::new("tar")
            .args([
                "--sort=name",
                "--mtime=@1",
                "--owner=0",
                "--group=0",
                "--numeric-owner",
                "--mode=u=rwX,go=rX",
                "--format=gnu",
                "--use-compress-program=zstd -3 -T1 -q",
                "-cf",
            ])
            .arg(&path)
            .arg("-C")
            .arg(format!("_archive/{kind}"))
            .arg("."),
        &path,
    )
}

fn package(json: &str, deps: &[PathBuf]) -> Result<()> {
    let out = PathBuf::from(env::var("out")?);
    let name = env::var("CRATE_NAME")?;
    let package = env::var("PKG_NAME")?;
    let proc_macro = env::var("IS_PROC_MACRO")? == "1";
    let rustc = PathBuf::from(env::var("RUSTC_OUT")?);
    let options = config(json, "$config.suffix, $config.topcoat, $config.assets[]")?;
    let stem = format!("lib{name}{}", options[0]);
    let expected = |ext: &str| -> Result<String> {
        let member = format!("{stem}.{ext}");
        let file = rustc.join(&member);
        if !file.is_file() {
            return Err(format!("missing {}", file.display()).into());
        }
        Ok(member)
    };
    let dynamic = || {
        expected(if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        })
    };
    let lib = if proc_macro {
        dynamic()?
    } else {
        expected("rlib")?
    };
    let meta = if proc_macro {
        lib.clone()
    } else {
        expected("rmeta")?
    };
    for kind in env::var("EXTRA_TYPES")?.split_whitespace() {
        match kind {
            "cdylib" => {
                dynamic()?;
            }
            "staticlib" => {
                expected("a")?;
            }
            _ => {}
        }
    }
    let files = entries(&rustc)?;
    let topcoat = &options[1];
    if !topcoat.is_empty() {
        let index = out.join("topcoat-assets");
        let mut artifacts = Vec::new();
        for file in &files {
            if read(file)?
                .windows(b"TOPCOAT_ASSET".len())
                .any(|w| w == b"TOPCOAT_ASSET")
            {
                artifacts.push(file);
            }
        }
        if !artifacts.is_empty() {
            run(
                Command::new(topcoat)
                    .arg("index")
                    .arg(&name)
                    .arg(env::current_dir()?)
                    .arg(&index)
                    .arg("")
                    .args(artifacts),
                &index,
            )?;
        }
        run(
            Command::new(topcoat)
                .arg("merge")
                .arg(&index)
                .args(deps.iter().map(|dep| dep.join("topcoat-assets"))),
            &index,
        )?;
    }
    let compile = Path::new("_archive/meta");
    let link = Path::new("_archive/lib");
    directory(compile)?;
    directory(link)?;
    for file in files {
        let dest = if proc_macro || file.extension().is_some_and(|s| s == "rmeta") {
            compile
        } else {
            link
        };
        install(&file, &dest.join(file.file_name().unwrap()), Install::Move)?;
    }
    let support = out.join("nix-support");
    directory(&support)?;
    let mut jq = Command::new(env!("JQ"));
    jq.args(["-cn", "--arg", "meta", &meta, "--arg", "lib", &lib]);
    if let Some(result) = env::var_os("SCRIPT_RESULT") {
        let script = PathBuf::from(result);
        native(Path::new(&env::var("OUT_DIR")?), compile)?;
        install(&script, &support.join("build-script.json"), Install::Copy)?;
        jq.arg("--slurpfile").arg("script").arg(script);
    } else {
        jq.args(["--argjson", "script", "[]"]);
    }
    archive(&out, "meta")?;
    let mut paths = BTreeSet::new();
    if !proc_macro {
        archive(&out, "lib")?;
        paths = closure(deps)?;
    }
    paths.insert(out.clone());
    let file = out.join(CLOSURE);
    at(
        &file,
        fs::write(
            &file,
            paths
                .iter()
                .map(|p| format!("{}\n", p.display()))
                .collect::<String>(),
        ),
    )?;

    let mut assets = BTreeSet::new();
    for (dep, m) in metadata(&deps.iter().cloned().collect())? {
        for asset in m.assets {
            install(&dep.join(&asset), &out.join(&asset), Install::Copy)?;
            assets.insert(asset);
        }
    }
    let share = out.join("share").join(package);
    directory(&share)?;
    for asset in &options[2..] {
        let src = relative(asset)?;
        if at(src, src.try_exists())? && src.is_dir() {
            install(src, &out.join(src), Install::Copy)?;
            install(src, &share.join(src), Install::Copy)?;
            assets.insert(asset.clone());
        }
    }
    let file = out.join(META);
    run(
        jq.arg(
            r#"
      ($ENV.IS_PROC_MACRO == "1") as $proc |
      {version:1, package:$ENV.PKG_NAME, crate:$ENV.CRATE_NAME, procMacro:$proc,
       metaArchive:($ENV.out + "/meta.tar.zst"), metaName:$meta,
       libArchive:(if $proc then null else $ENV.out + "/lib.tar.zst" end), libName:$lib,
       links:($script[0].links // []), assets:$ARGS.positional}
    "#,
        )
        .arg("--args")
        .args(assets)
        .stdout(at(&file, fs::File::create(&file))?),
        &file,
    )
}

#[derive(Clone, Copy)]
enum Layer {
    Dependency,
    Workspace,
    Override,
}

struct Asset {
    source: PathBuf,
    directory: bool,
}

// Resolve before writing either tree. This keeps both providers available
// for diagnostics and prevents an override from hiding a dependency clash.
#[derive(Default)]
struct Assets(BTreeMap<PathBuf, Asset>);

impl Assets {
    fn add(&mut self, src: &Path, dest: &Path, layer: Layer) -> Result<()> {
        let meta = at(src, fs::metadata(src))?;
        let directory = meta.is_dir();
        if !meta.is_file() && (!directory || at(src, fs::symlink_metadata(src))?.is_symlink()) {
            return Err(format!("unsupported asset {}", src.display()).into());
        }
        if let Some(old) = self.0.get(dest) {
            if old.directory != directory
                || (!directory
                    && matches!(layer, Layer::Dependency)
                    && read(&old.source)? != read(src)?)
            {
                return Err(format!(
                    "conflicting asset {} from {} and {}",
                    dest.display(),
                    old.source.display(),
                    src.display()
                )
                .into());
            }
            if !directory && !matches!(layer, Layer::Override) {
                return Ok(());
            }
        }
        self.0.insert(
            dest.to_owned(),
            Asset {
                source: src.to_owned(),
                directory,
            },
        );
        if directory {
            for file in entries(src)? {
                self.add(&file, &dest.join(file.file_name().unwrap()), layer)?;
            }
        }
        Ok(())
    }

    fn publish(&self, root: &Path) -> Result<()> {
        for (path, asset) in &self.0 {
            let target = root.join(path);
            if asset.directory {
                directory(&target)?;
            } else {
                directory(target.parent().unwrap())?;
                install(&asset.source, &target, Install::Copy)?;
            }
        }
        Ok(())
    }
}

fn assets(json: &str, deps: &[PathBuf]) -> Result<()> {
    let out = PathBuf::from(env::var("out")?);
    let bin = env::var("BIN_NAME")?;
    let mut files = Assets::default();
    for (path, dep) in metadata(&closure(deps)?)? {
        for dir in dep.assets {
            files.add(&path.join(&dir), relative(&dir)?, Layer::Dependency)?;
        }
    }
    let sources = config(
        json,
        r#"
        ($config.workspace | to_entries[] | "workspace", .value, .key),
        ($config.local[] | "local", ., .),
        ($config.extra[] | "extra", .path, .name)
    "#,
    )?;
    for row in sources.chunks_exact(3) {
        let src = Path::new(&row[1]);
        let dest = relative(&row[2])?;
        match row[0].as_str() {
            "workspace" => files.add(src, dest, Layer::Workspace)?,
            "local" => {
                if at(src, src.try_exists())? && src.is_dir() {
                    files.add(src, dest, Layer::Override)?;
                }
            }
            "extra" => files.add(src, &Path::new("assets").join(dest), Layer::Override)?,
            _ => return Err("invalid asset layer".into()),
        }
    }
    files.publish(&out.join("bin"))?;
    files.publish(&out.join("share").join(bin))
}

fn main() {
    let args: Vec<_> = env::args().skip(1).collect();
    let result = match args.as_slice() {
        [cmd, json, dir, mode, deps @ ..] if cmd == "stage" => stage(
            json,
            dir,
            mode,
            &deps.iter().map(PathBuf::from).collect::<Vec<_>>(),
        ),
        [cmd, json, deps @ ..] if matches!(cmd.as_str(), "package" | "assets") => {
            let paths = deps.iter().map(PathBuf::from).collect::<Vec<_>>();
            if cmd == "assets" {
                assets(json, &paths)
            } else {
                package(json, &paths)
            }
        }
        _ => {
            Err("expected stage JSON DIR MODE [DEPS...] or (package|assets) JSON [DEPS...]".into())
        }
    };
    if let Err(e) = result {
        eprintln!(
            "{}: {e}",
            env::var("PKG_NAME")
                .or_else(|_| env::var("CARGO_PKG_NAME"))
                .unwrap_or_else(|_| "bloomery-artifacts".into())
        );
        std::process::exit(1);
    }
}
