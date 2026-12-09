param([Parameter(Mandatory=$true)][string]$Output)
# Producer-only preparation. The clean container receives only the bundle and,
# in the separate audit run, two prebuilt compiler sentinels. No build tree.
$ErrorActionPreference='Stop'
New-Item -ItemType Directory -Path $Output|Out-Null
$Output=(Resolve-Path $Output).Path
$headers=@{Authorization="Bearer $env:GH_TOKEN";Accept='application/vnd.github+json';'X-GitHub-Api-Version'='2022-11-28'}
$repo='https://api.github.com/repos/Ryd-rb/FluxR-lang'
$run=Invoke-RestMethod "$repo/actions/runs/48207534825/attempts/1" -Headers $headers
if($run.head_sha -ne '57137ff80d12b6382ac0eb589ad9258fae80a355' -or $run.conclusion -ne 'success' -or $run.name -ne 'Complete game product'){throw 'Upstream run identity/status changed'}
$artifact=Invoke-RestMethod "$repo/actions/artifacts/16240585656" -Headers $headers
if($artifact.workflow_run.id -ne 48207534825 -or $artifact.expired -or $artifact.name -ne 'game-product-windows-x64-48207534825-1'){throw 'Upstream artifact identity changed/expired'}
$run|ConvertTo-Json -Depth 20|Set-Content "$Output/upstream-run.json"
$artifact|ConvertTo-Json -Depth 20|Set-Content "$Output/upstream-artifact.json"
Invoke-WebRequest "$repo/actions/artifacts/16240585656/zip" -Headers $headers -OutFile "$Output/upstream.zip"
if((Get-FileHash "$Output/upstream.zip").Hash.ToLowerInvariant() -ne '20e8ee4458801c37c49bedf7bf7598173ba3e4d9dc8783e9c70e3926530aa1fe'){throw 'Upstream ZIP digest mismatch'}
Expand-Archive -LiteralPath "$Output/upstream.zip" -DestinationPath "$Output/upstream"
# Host is downloaded unchanged, never rebuilt by this workflow.
rustup toolchain install 1.99.1 --profile minimal
if($LASTEXITCODE){exit $LASTEXITCODE}
cargo fetch --locked --manifest-path crates/fluxr-game-host/Cargo.toml
if($LASTEXITCODE){exit $LASTEXITCODE}
cargo build --manifest-path crates/fluxr-game-pack/Cargo.toml --release --locked -j 2 --target-dir "$Output/producer-target" 2>&1|Tee-Object "$Output/utility-build.log"
if($LASTEXITCODE){exit $LASTEXITCODE}
cargo test --manifest-path crates/fluxr-game-pack/Cargo.toml --release --locked -j 2 --target-dir "$Output/producer-target" 2>&1|Tee-Object "$Output/utility-tests.log"
if($LASTEXITCODE){exit $LASTEXITCODE}
New-Item -ItemType Directory "$Output/microsoft-licenses","$Output/sentinels","$Output/wire-probe"|Out-Null
rustc -Vv|Out-File "$Output/toolchain.txt"
cargo -V|Out-File -Append "$Output/toolchain.txt"
$rustRoot=rustc --print sysroot
if($LASTEXITCODE){exit $LASTEXITCODE}
Invoke-WebRequest 'https://learn.microsoft.com/en-us/visualstudio/releases/2022/redistribution' -OutFile "$Output/microsoft-licenses/Redistribution.html"
Invoke-WebRequest 'https://visualstudio.microsoft.com/license-terms/vs2022-cruntime/' -OutFile "$Output/microsoft-licenses/Runtime-License.html"
$vs=& "${env:ProgramFiles(x86)}/Microsoft Visual Studio/Installer/vswhere.exe" -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
$dumpbin=@(Get-ChildItem "$vs/VC/Tools/MSVC/*/bin/Hostx64/x64/dumpbin.exe"|Sort-Object FullName -Descending)[0].FullName
$crt=@(Get-ChildItem "$vs/VC/Redist/MSVC/*/x64/Microsoft.VC143.CRT/vcruntime140.dll"|Sort-Object FullName -Descending)[0].FullName
python -B tools/package_game_host.py --host "$Output/upstream/product-host/release/fluxr-game-host.exe" --tool "$Output/producer-target/release/fluxr-game-pack.exe" --product "$Output/upstream/product-evidence" --output "$Output/bundle" --evidence "$Output/assembly" --dumpbin $dumpbin --crt $crt --rust-license-directory "$rustRoot/share/doc/rust" --microsoft-license "$Output/microsoft-licenses/Redistribution.html" --microsoft-license "$Output/microsoft-licenses/Runtime-License.html"
if($LASTEXITCODE){exit $LASTEXITCODE}
& "$Output/bundle/fluxr-game-pack.exe" archive "$Output/bundle" "$Output/shipping.fxpack"
if($LASTEXITCODE){exit $LASTEXITCODE}
Copy-Item "$Output/producer-target/release/compiler-sentinel.exe" "$Output/sentinels/cargo.exe"
Copy-Item "$Output/producer-target/release/compiler-sentinel.exe" "$Output/sentinels/rustc.exe"
Copy-Item $crt "$Output/sentinels/vcruntime140.dll"
Copy-Item "$Output/producer-target/release/wire-probe.exe" "$Output/wire-probe/wire-probe.exe"
Copy-Item $crt "$Output/wire-probe/vcruntime140.dll"
Copy-Item tools/test_game_wire.ps1 "$Output/wire-probe/test_game_wire.ps1"
$env:FLUXR_SENTINEL_LOG="$Output/sentinel-self-test.log"
& "$Output/sentinels/cargo.exe"
if($LASTEXITCODE -ne 87){throw 'Cargo sentinel self-test failed'}
& "$Output/sentinels/rustc.exe"
if($LASTEXITCODE -ne 87 -or @(Get-Content "$Output/sentinel-self-test.log").Count -ne 2){throw 'Rustc sentinel self-test failed'}
Get-FileHash "$Output/sentinels/*","$Output/wire-probe/*","$Output/bundle/fluxr-game-pack.exe","$Output/bundle/runtime/fluxr-game-host.exe"|ConvertTo-Json|Set-Content "$Output/native-identities.json"
# Both expected sentinel failures were checked; do not leak code 87 to CI.
exit 0
