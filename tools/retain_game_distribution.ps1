param([Parameter(Mandatory=$true)][string]$Output)
# Explicit retention only; never deletes build/test outputs or follows links.
$ErrorActionPreference='Stop'
if(!(Test-Path -LiteralPath $Output)){throw 'Producer did not create an output directory'}
$root=(Resolve-Path -LiteralPath $Output).Path
$retained=Join-Path $root 'retained'
New-Item -ItemType Directory -Path $retained|Out-Null
$script:total=0L; $script:count=0
$records=@()
function Retain([string]$relative) {
    $from=Join-Path $root $relative
    if(!(Test-Path -LiteralPath $from -PathType Leaf)){return}
    $item=Get-Item -LiteralPath $from -Force
    if($item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Linked retention input'}
    $script:total+=$item.Length; $script:count++
    if($item.Length -gt 67108864 -or $script:total -gt 268435456 -or $script:count -gt 1024){throw 'Evidence retention bound exceeded'}
    $to=Join-Path $retained $relative
    New-Item -ItemType Directory -Path (Split-Path $to) -Force|Out-Null
    Copy-Item -LiteralPath $from -Destination $to
}
foreach($name in @('upstream.zip','upstream-run.json','upstream-artifact.json','image-inspect.json','toolchain.txt','utility-build.log','utility-tests.log','native-identities.json','sentinel-self-test.log','clean-acquisition.log','sentinel-acquisition.log','clean-container.log','sentinel-container.log')){Retain $name}
foreach($name in @('assembly.json','bootstrap.json','bootstrap.log','verify-upstream.json','verify-upstream.log','host-imports.txt','utility-imports.txt','crt-imports.txt')){Retain "assembly/$name"}
foreach($name in @('cargo.exe','rustc.exe','vcruntime140.dll')){Retain "sentinels/$name"}
foreach($name in @('wire-probe.exe','vcruntime140.dll','test_game_wire.ps1')){Retain "wire-probe/$name"}
foreach($run in @('clean-data','sentinel-data')) {
    foreach($name in @('acquisition.json','target-inventory.json','wire-probe.json','compiler-audit.json','compiler-invocations.log')){Retain "$run/$name"}
    foreach($name in @('environment.json','result.json','failed.json','persistent-host.json')){Retain "$run/workflow/$name"}
    $at=Join-Path $root "$run/workflow"
    if(Test-Path -LiteralPath $at){
        foreach($file in Get-ChildItem -LiteralPath $at -File|Where-Object {$_.Name -match '^(command|request)-[0-9]+\.json$'}) {Retain "$run/workflow/$($file.Name)"}
    }
}
@{files=$script:count;bytes=$script:total;scope='Shipping archive, exact upstream archive/proof, native sentinels and compact execution diagnostics; excludes Cargo/deps and redundant working/negative bundles';upstream_recovery='The exact upstream ZIP is retained here. If the Actions source artifact expires, restore this archived ZIP with its pinned SHA; never substitute a rebuild or another run.'}|ConvertTo-Json|Set-Content (Join-Path $retained 'retention.json')
