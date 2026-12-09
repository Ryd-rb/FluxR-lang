#!/usr/bin/env python3
"""Producer-only assembly of an already qualified host and prebuilt pack tool.

Python/Cargo are never included or invoked by the shipped ordinary workflow.
License texts and the Microsoft runtime must already exist locally. No network
retrieval, native build, installer or machine configuration occurs here.
"""
from __future__ import annotations
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tomllib
import uuid
import zipfile

ROOT = Path(__file__).resolve().parents[1]
HOST_SHA = "30382f99689bf633307850878d17e00365268cf6cf23315de4be06e27ce74344"
SOURCE = "b2a931c822e744309d3984a20ccfb415ba247800"
PRODUCT_SHA = "19d3ed92315db875fbb54c478c183da56f3a01386150b7f82d69985b3da9bd51"
POLICIES = {
    HOST_SHA: (SOURCE,"rendered",PRODUCT_SHA),
    "2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0": (
        "57137ff80d12b6382ac0eb589ad9258fae80a355","headless","2a2b65b8684d025beca9caa8772810d2ef85899e8093d66ad2db47e22918f21c"),
}
SEAL_SHA = "9b5d0a7f5018914c9ca68b16db9e8aef4e330d1f4482bc13914b6478ce66069d"
SYSTEM = {"kernel32.dll", "ntdll.dll", "bcryptprimitives.dll", "imm32.dll", "gdi32.dll", "ole32.dll", "shell32.dll", "user32.dll"}

def sha(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()

def save(path, data):
    with Path(path).open("x", encoding="utf-8") as f:
        json.dump(data, f, indent=2, allow_nan=False)
        f.write("\n")

def copy(source, destination):
    source, destination = Path(source), Path(destination)
    if source.is_symlink() or getattr(source.stat(),"st_file_attributes",0) & 0x400:
        raise ValueError(f"linked source: {source}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with destination.open("xb") as f:
        f.write(source.read_bytes())

def license_inventory(materials, registry):
    """Retain license texts for the full pinned lock graph, including target-only
    packages. This is deliberately a conservative superset of linked crates.
    Missing license texts stop assembly rather than inventing a license grant.
    """
    packages = {}
    for lock in [ROOT/"crates/fluxr-game-host/Cargo.lock", ROOT/"crates/fluxr-game-pack/Cargo.lock"]:
        for package in tomllib.loads(lock.read_text())["package"]:
            if package.get("source", "").startswith("registry+"):
                packages[(package["name"], package["version"])] = package
    inventory = []
    for (name, version), package in sorted(packages.items()):
        matches = list(registry.glob(f"*/{name}-{version}/Cargo.toml"))
        if len(matches) != 1:
            raise ValueError(f"missing/ambiguous offline license source: {name}-{version}")
        manifest = matches[0]
        meta = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        paths = {p for p in manifest.parent.iterdir() if p.is_file() and re.match(r"(?i)^(license|licence|copying|notice|copyright)([-_.].*)?$", p.name)}
        if meta.get("license-file"):
            paths.add(manifest.parent/meta["license-file"])
        # Some registry distributions retain license texts in their legal folder.
        for folder in ["license", "licenses", "legal"]:
            directory = manifest.parent/folder
            if directory.is_dir():
                paths.update(p for p in directory.rglob("*") if p.is_file())
        origin = "license texts supplied in the registry package"
        dest_root = materials/"licenses/crates"/f"{name}-{version}"
        if not paths:
            # Several upstream published crates omit their license file while
            # explicitly licensing the crate under MIT in Cargo metadata. Keep
            # that exact declaration and authors. This is a declared MIT option,
            # not an invented upstream copyright/license file or a grant by us.
            expression = meta.get("license", "")
            if not re.search(r"\bMIT\b",expression) or not meta.get("authors"):
                raise ValueError(f"missing upstream license text/declaration: {name}-{version}")
            copy(manifest,dest_root/"UPSTREAM-Cargo.toml")
            if (manifest.parent/".cargo_vcs_info.json").exists():
                copy(manifest.parent/".cargo_vcs_info.json",dest_root/"UPSTREAM-vcs.json")
            body=(ROOT/"LICENSE").read_text().split("Permission is hereby granted",1)[1]
            text=("MIT License\n\nUpstream crate authors (verbatim Cargo metadata):\n"+"\n".join(meta["authors"])+
                  "\n\nThis package declares "+expression+". MIT is the selected option.\n"+
                  "The registry package omits a separate license text; the declaration is retained in UPSTREAM-Cargo.toml.\n\nPermission is hereby granted"+body)
            (dest_root/"MIT-declared-option.txt").write_text(text,encoding="utf-8")
            origin="MIT option explicitly declared by upstream Cargo metadata; standard MIT terms, exact authors, retained declaration; no original upstream license-file claim"
        texts = []
        for path in sorted(paths):
            relative = path.relative_to(manifest.parent)
            dest = materials/"licenses/crates"/f"{name}-{version}"/relative
            copy(path, dest)
            texts.append(dict(path=dest.relative_to(materials).as_posix(), sha256=sha(dest)))
        if not paths:
            texts=[dict(path=p.relative_to(materials).as_posix(),sha256=sha(p)) for p in sorted(dest_root.iterdir())]
        inventory.append(dict(name=name, version=version, license=meta.get("license"), checksum=package["checksum"], text_origin=origin, texts=texts))
    save(materials/"licenses/crates.json", dict(scope="complete host and utility lock graphs; includes unlinked target-only dependencies", packages=inventory))

def imports(dumpbin, path, evidence):
    result = subprocess.run([str(dumpbin), "/dependents", str(path)], capture_output=True, timeout=60)
    evidence.write_bytes(result.stdout + result.stderr)
    if result.returncode:
        raise ValueError(f"dependency inspection failed: {path}")
    names = sorted(set(re.findall(r"(?im)^\s+([a-z0-9_.-]+\.dll)\s*$", result.stdout.decode("utf-8", errors="replace"))))
    if not names:
        raise ValueError("empty native import inventory")
    for name in names:
        if name.lower() not in SYSTEM | {"vcruntime140.dll"} and not name.lower().startswith("api-ms-win-"):
            raise ValueError(f"unreviewed native runtime dependency: {name}")
    return names

def standard_zip(bundle, destination):
    """Ordinary Windows extraction bootstraps the included native utility.
    Stored entries and fixed metadata keep this data assembly deterministic.
    This does not claim reproducible native compilation.
    """
    destination=destination.absolute()
    if destination.exists():
        raise ValueError("ZIP destination must be new")
    destination.parent.mkdir(parents=True,exist_ok=True)
    temporary=destination.with_name(destination.name+".partial-"+uuid.uuid4().hex)
    manifest=json.loads((bundle/"distribution.json").read_text(encoding="utf-8"))
    names=sorted(["distribution.json",*[entry["path"] for entry in manifest["files"]]])
    try:
        with zipfile.ZipFile(temporary,"x",compression=zipfile.ZIP_STORED,allowZip64=False) as archive:
            for name in names:
                info=zipfile.ZipInfo(name,date_time=(1980,1,1,0,0,0))
                info.create_system=0
                info.external_attr=0x20
                info.compress_type=zipfile.ZIP_STORED
                archive.writestr(info,(bundle/name).read_bytes())
        if destination.exists():
            raise ValueError("ZIP destination appeared during assembly")
        temporary.rename(destination)
    finally:
        if temporary.exists():
            metadata=temporary.lstat()
            if metadata.st_nlink==1 and not temporary.is_symlink() and not getattr(metadata,"st_file_attributes",0)&0x400:
                temporary.unlink()

def assemble(args):
    from qualify_game_product import bounded, require_process
    out = args.output.resolve()
    evidence = args.evidence.resolve()
    if out.exists() or evidence.exists():
        raise ValueError("output and evidence must be new paths")
    if args.zip_output and (args.zip_output.exists() or (args.zip_output.parent/"INSTALL.txt").exists()):
        raise ValueError("ZIP and INSTALL.txt destinations must be new")
    evidence.mkdir(parents=True)
    host_sha = sha(args.host)
    if host_sha not in POLICIES:
        raise ValueError("unknown host; explicit qualification and policy update required")
    source,profile,product_sha = POLICIES[host_sha]
    if sha(args.product/"product.json") != product_sha:
        raise ValueError("not the exact accepted frozen FLX-025 host/product")
    row = bounded([sys.executable,"-B",ROOT/"tools/qualify_game_product.py","verify",args.product/"product.json",
                   "--host",args.host,"--expected-source-commit",source,"--expected-target","x86_64-pc-windows-msvc",
                   "--expected-profile",profile,"--expected-manifest-sha256",SEAL_SHA,
                   "--scenario-manifest",args.product/"scenario-manifest.json"], evidence/"verify-upstream.log")
    save(evidence/"verify-upstream.json",row)
    require_process(row)
    materials = evidence/"materials"
    materials.mkdir()
    copy(ROOT/"LICENSE",materials/"licenses/LICENSE-FluxR")
    copy(ROOT/"examples/games/arena/assets/LICENSE",materials/"licenses/LICENSE-Relay-Yard-assets")
    for license_path in args.microsoft_license:
        copy(license_path,materials/"licenses/Microsoft"/license_path.name)
    license_inventory(materials,args.registry)
    # Rust's statically linked standard runtime has its own attribution inventory
    # outside Cargo.lock. Copy the actual installed pinned toolchain's notices.
    rust_notice=args.rust_license_directory/"COPYRIGHT-library.html"
    copy(rust_notice,materials/"licenses/rust-runtime/COPYRIGHT-library.html")
    rust_texts=sorted((args.rust_license_directory/"licenses").glob("*.txt"))
    if not rust_texts:
        raise ValueError("missing pinned Rust standard-runtime license texts")
    for path in rust_texts:
        copy(path,materials/"licenses/rust-runtime"/path.name)
    for name in ["product.json","scenario-manifest.json"]:
        copy(args.product/name,materials/"qualification"/name)
    if args.rendered_product:
        if host_sha!="2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0" or sha(args.rendered_product/"product.json")!="aa2d1334bfad5ba1d96ddf4433d22e303390af7a55ccbcbdaaf6b66e66351f90":
            raise ValueError("unexpected supplementary rendered record")
        row=bounded([sys.executable,"-B",ROOT/"tools/qualify_game_product.py","verify",args.rendered_product/"product.json",
                     "--host",args.host,"--expected-source-commit",source,"--expected-target","x86_64-pc-windows-msvc",
                     "--expected-profile","rendered","--expected-manifest-sha256",SEAL_SHA,
                     "--scenario-manifest",args.rendered_product/"scenario-manifest.json"],evidence/"verify-rendered.log")
        save(evidence/"verify-rendered.json",row); require_process(row)
        copy(args.rendered_product/"product.json",materials/"qualification/rendered-product.json")
    copy(ROOT/"docs/game-distribution-v1.md",materials/"OFFLINE-USE.md")
    copy(ROOT/"tools/test_offline_game.ps1",materials/"development/test_offline_game.ps1")
    for filename in ["schemas/game-api-v1.json","schemas/game-agent-tools-v1.json","schemas/game-authoring-v1.json","docs/game-api-v1/bindings.fluxr"]:
        copy(ROOT/filename,materials/"contracts"/Path(filename).name)
    # Copy Cargo's hard-linked product into durable, ordinary-file retention.
    tool = evidence/"prebuilt/fluxr-game-pack.exe"
    copy(args.tool,tool)
    deps = dict(host=imports(args.dumpbin,args.host,evidence/"host-imports.txt"),utility=imports(args.dumpbin,tool,evidence/"utility-imports.txt"),
                msvc_runtime=imports(args.dumpbin,args.crt,evidence/"crt-imports.txt"))
    if args.crt.name.lower() != "vcruntime140.dll":
        raise ValueError("expected unmodified x64 VCRUNTIME140.dll from licensed VS redist directory")
    copy(args.crt,materials/"runtime/vcruntime140.dll")
    copy(args.crt,materials/"vcruntime140.dll")
    save(materials/"native-libraries.json",dict(schema="fluxr-native-library-inventory-v1",target="x86_64-pc-windows-msvc",static_imports=deps,
        bundled=[dict(path=p,sha256=sha(args.crt),origin="Visual Studio 2022 x64 Microsoft.VC143.CRT redistributable, unmodified") for p in ["runtime/vcruntime140.dll","vcruntime140.dll"]],
        platform_libraries="Windows OS and UCRT/api-set libraries are supplied by the target OS; never copied from System32",
        dynamic_devices="OpenGL and platform audio backends require actual device qualification; no Linux/macOS/container graphics claim"))
    row = bounded([tool,"bootstrap",args.host,ROOT/"examples/games/arena",materials,out],evidence/"bootstrap.log")
    save(evidence/"bootstrap.json",row)
    require_process(row)
    if args.zip_output:
        standard_zip(out,args.zip_output)
        edition="desktop-render-qualified" if profile=="rendered" or args.rendered_product else "headless-only"
        installation=("FluxR Windows x64 distribution: "+edition+"\n\n"+
            "1. Use Windows Extract All, or PowerShell Expand-Archive, on "+args.zip_output.name+" into a new directory.\n"+
            "2. Read OFFLINE-USE.md there. fluxr-game-pack.exe and its app-local CRT are already included.\n"+
            "3. Create a separate writable cache. Run: .\\fluxr-game-pack.exe validate FULL_BUNDLE_PATH\n"+
            "4. Run: .\\fluxr-game-pack.exe launch FULL_BUNDLE_PATH FULL_CACHE_PATH "+("play" if edition=="desktop-render-qualified" else "headless win")+"\n\n"+
            "No Python, Cargo, rustc, checkout, installer or online dependency retrieval is needed after extraction.\n"+
            ("This CI package is headless-only and deliberately rejects rendered play. Use the separately named, locally delivered desktop ZIP for render-qualified play.\n" if edition=="headless-only" else "Rendered qualification is scoped to the tested Windows x64 native target/device. Other devices remain unqualified.\n"))
        with (args.zip_output.parent/"INSTALL.txt").open("x",encoding="utf-8") as instructions:
            instructions.write(installation)
    save(evidence/"assembly.json",dict(schema="fluxr-game-assembly-v1",command=[sys.executable,*sys.argv],host_sha256=host_sha,product_sha256=product_sha,qualification_source=source,qualification_profile=profile,
        utility_sha256=sha(tool),created_at_packaging=["distribution.json","native-libraries.json","licenses/crates.json","archive headers","per-session cache and author config"],
        built_before_packaging=["runtime/fluxr-game-host.exe","fluxr-game-pack.exe","vcruntime140.dll"],
        copied_without_native_build=["checked FluxR source","assets","sealed cases","qualification receipts","license texts","interface contracts"],
        manifest_sha256=sha(out/"distribution.json"),output=str(out),standard_zip=str(args.zip_output) if args.zip_output else None,
        standard_zip_sha256=sha(args.zip_output) if args.zip_output else None))
    print(json.dumps(dict(output=str(out),evidence=str(evidence),status="assembled_not_clean_target_qualification")))

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host",type=Path,required=True)
    parser.add_argument("--tool",type=Path,required=True)
    parser.add_argument("--product",type=Path,required=True)
    parser.add_argument("--rendered-product",type=Path)
    parser.add_argument("--output",type=Path,required=True)
    parser.add_argument("--zip-output",type=Path)
    parser.add_argument("--evidence",type=Path,required=True)
    parser.add_argument("--registry",type=Path,default=Path.home()/".cargo/registry/src")
    parser.add_argument("--rust-license-directory",type=Path,default=Path.home()/".rustup/toolchains/1.99.1-x86_64-pc-windows-msvc/share/doc/rust")
    parser.add_argument("--dumpbin",type=Path,required=True)
    parser.add_argument("--crt",type=Path,required=True)
    parser.add_argument("--microsoft-license",type=Path,action="append",required=True)
    assemble(parser.parse_args())

if __name__ == "__main__":
    main()
