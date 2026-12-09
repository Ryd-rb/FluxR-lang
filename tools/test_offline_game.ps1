param(
    [Parameter(Mandatory=$true)][string]$Bundle,
    [Parameter(Mandatory=$true)][string]$Evidence,
    [switch]$RequireClean,
    [switch]$SentinelAudit
)
# Runs from a shipped bundle with Windows PowerShell or pwsh. No Python/Rust,
# module downloads, checkout, machine settings, network retrieval or image tests.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$Bundle = (Resolve-Path -LiteralPath $Bundle).Path
if (Test-Path -LiteralPath $Evidence) { throw 'Evidence must be a new directory' }
New-Item -ItemType Directory -Path $Evidence | Out-Null
$Evidence = (Resolve-Path -LiteralPath $Evidence).Path
$tool = Join-Path $Bundle 'fluxr-game-pack.exe'
$cache = Join-Path $Evidence 'external cache 日本語'
New-Item -ItemType Directory -Path $cache | Out-Null
$script:counter = 0
$script:requests = 0
$script:rows = @()
$utf8 = New-Object System.Text.UTF8Encoding($false)
function Json($value) { ConvertTo-Json -InputObject $value -Depth 100 -Compress }
function Save($name,$value) { [IO.File]::WriteAllText((Join-Path $Evidence $name),(Json $value),$utf8) }
function Digest($path) {
    $stream=[IO.File]::OpenRead($path); $hasher=[Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($hasher.ComputeHash($stream)).Replace('-','').ToLowerInvariant() }
    finally { $stream.Dispose(); $hasher.Dispose() }
}
function Check($condition,$name) { if (!$condition) { throw "Predicate failed: $name" } }
function Start-Utf8Process($info) {
    # .NET Framework creates and auto-flushes StandardInput at Process.Start,
    # before BaseStream is accessible. Select a BOM-free client encoding for
    # that creation, then immediately restore this caller's console encoding.
    $previous=[Console]::InputEncoding
    try { [Console]::InputEncoding=$utf8; return [Diagnostics.Process]::Start($info) }
    finally { [Console]::InputEncoding=$previous }
}
function Invoke-Pack([string[]]$Arguments,[int]$Expected=0) {
    $script:counter++
    $start=[DateTime]::UtcNow
    # ArgumentList is absent in Windows PowerShell 5.1; use documented Windows
    # quoting for these paths (no quotes or trailing directory separators).
    $si = New-Object Diagnostics.ProcessStartInfo
    $si.FileName=$tool
    $si.Arguments=($Arguments | ForEach-Object { if ($_ -match '["\r\n]' -or $_.EndsWith('\')) { throw 'unsupported argument quoting' }; '"'+$_+'"' }) -join ' '
    $si.UseShellExecute=$false; $si.CreateNoWindow=$true
    $si.RedirectStandardOutput=$true; $si.RedirectStandardError=$true
    $si.StandardOutputEncoding=$utf8; $si.StandardErrorEncoding=$utf8
    $p=[Diagnostics.Process]::Start($si)
    $stdout=$p.StandardOutput.ReadToEndAsync(); $stderr=$p.StandardError.ReadToEndAsync()
    if (!$p.WaitForExit(120000)) { $p.Kill(); $p.WaitForExit(); throw 'pack command deadline' }
    $text=$stdout.GetAwaiter().GetResult(); $errors=$stderr.GetAwaiter().GetResult()
    Check ($text.Length -lt 33554432 -and $errors.Length -lt 33554432) 'output bounds'
    $row=@{arguments=$Arguments;pid=$p.Id;exit_code=$p.ExitCode;started_utc=$start.ToString('o');elapsed_ms=([DateTime]::UtcNow-$start).TotalMilliseconds;stdout=$text;stderr=$errors;expected=$Expected}
    Save ('command-{0:D3}.json' -f $script:counter) $row
    $script:rows+=,$row
    Check ($p.ExitCode -eq $Expected) ('command status: '+($Arguments -join ' ')+': '+$errors)
    return $row
}
function Negative($name,[scriptblock]$mutation,[string]$diagnostic) {
    $copy=Join-Path $Evidence ('negative-'+$name)
    Copy-Item -LiteralPath $Bundle -Destination $copy -Recurse
    & $mutation $copy
    $r=Invoke-Pack @('launch',$copy,$cache,'headless','win') 1
    Check ($r.stderr -match $diagnostic) ('diagnostic '+$name)
    Check ($r.stderr -notmatch 'game_host_started') ('no partially admitted gameplay '+$name)
}
function Manifest-Edit($copy,[scriptblock]$edit) {
    $path=Join-Path $copy 'distribution.json'; $m=Get-Content -LiteralPath $path -Raw|ConvertFrom-Json
    & $edit $m
    [IO.File]::WriteAllText($path,(Json $m),$utf8)
}
function Request($kind,$operation) {
    $script:requests++
    $id='offline-'+$script:requests
    if ($kind -eq 'tools') { $action=@{kind='tools';request=@{protocol='fluxr-game-agent-tools-v1';request_id=$id;operation=$operation}} }
    elseif ($kind -eq 'author') { $action=@{kind='author';operation=$operation} }
    else { $action=@{kind=$kind} }
    $envelope=@{protocol='fluxr-game-authoring-v1';request_id=$id;author='owner';credential_hex=$script:key;action=$action}
    # Windows PowerShell 5.1 can select a console-dependent StreamWriter encoding
    # (including a preamble) for Process.StandardInput. The native protocol is
    # strict UTF-8 JSON lines. Write exact UTF-8 bytes with no BOM or transcoding.
    $wire=$utf8.GetBytes((Json $envelope)+"`n")
    $script:hostProcess.StandardInput.BaseStream.Write($wire,0,$wire.Length)
    $script:hostProcess.StandardInput.BaseStream.Flush()
    $read=$script:hostProcess.StandardOutput.ReadLineAsync()
    Check ($read.Wait(30000)) 'bounded author response'
    $line=$read.GetAwaiter().GetResult(); Check ($null -ne $line) 'host alive'
    $r=$line|ConvertFrom-Json
    Save ('request-{0:D3}.json' -f $script:requests) @{route=$kind;operation=$operation;response=$r;launcher_pid=$script:hostProcess.Id}
    Check ($r.request_id -eq $id -and $r.outcome -eq 'ok') ('author request '+$id+': '+$line)
    return $r.result
}
try {
    $found=@()
    foreach ($name in @('cargo','rustc','python','python3','py')) { $cmd=Get-Command $name -ErrorAction SilentlyContinue; if ($cmd) { $found+=@($cmd|ForEach-Object Source) } }
    Save 'environment.json' @{os=[Environment]::OSVersion.ToString();process_bits=([IntPtr]::Size*8);cwd=(Get-Location).Path;bundle=$Bundle;cache=$cache;tools_detected=$found;require_clean=[bool]$RequireClean;sentinel_audit=[bool]$SentinelAudit;environment_proof='Independent disposable-target inventory/network/mount proof is required in addition to this script'}
    if ($RequireClean -and !$SentinelAudit) { Check ($found.Count -eq 0) 'no development tool commands on clean target' }
    $original=Digest (Join-Path $Bundle 'distribution.json')
    $hostDigest=Digest (Join-Path $Bundle 'runtime/fluxr-game-host.exe')
    $toolDigest=Digest $tool
    $null=Invoke-Pack @('identity')
    $null=Invoke-Pack @('validate',$Bundle)
    $distribution=Get-Content (Join-Path $Bundle 'distribution.json') -Raw|ConvertFrom-Json
    if ($distribution.qualification_profile -eq 'headless' -and !(Test-Path (Join-Path $Bundle 'qualification/rendered-product.json'))) {
        $r=Invoke-Pack @('launch',$Bundle,$cache,'play') 1
        Check ($r.stderr -match 'unqualified_device' -and $r.stderr -notmatch 'game_host_started') 'headless qualification cannot admit an unqualified graphics device'
    }
    foreach ($case in @('win','lose_restart','cover_occlusion')) { $null=Invoke-Pack @('launch',$Bundle,$cache,'headless',$case) }
    $a=Join-Path $Evidence 'first.fxpack'; $b=Join-Path $Evidence 'second.fxpack'
    $null=Invoke-Pack @('archive',$Bundle,$a); $null=Invoke-Pack @('archive',$Bundle,$b)
    Check ((Digest $a) -eq (Digest $b)) 'deterministic data archive'
    $relocated=Join-Path $Evidence 'relocated espace Été 日本語'
    $null=Invoke-Pack @('unpack',$a,$relocated)
    Check ((Digest (Join-Path $relocated 'runtime/fluxr-game-host.exe')) -eq $hostDigest) 'relocated actual host identity'
    Check ((Digest (Join-Path $relocated 'fluxr-game-pack.exe')) -eq $toolDigest) 'relocated actual utility identity'
    # Actually run the relocated utility rather than the original path.
    $oldTool=$tool; $tool=Join-Path $relocated 'fluxr-game-pack.exe'
    $null=Invoke-Pack @('launch',$relocated,$cache,'headless','win'); $tool=$oldTool
    $workspace=Join-Path $Evidence 'editable game é'
    $null=Invoke-Pack @('workspace',$Bundle,$workspace)
    $source=Join-Path $workspace 'game.fluxr'
    $before=[IO.File]::ReadAllText($source)
    Check ($before.Contains('fn player_speed 0  float ret 0.18f')) 'expected original gameplay'
    [IO.File]::WriteAllText($source,$before.Replace('fn player_speed 0  float ret 0.18f','fn player_speed 0  float ret 0.19f'),$utf8)
    $audio=Join-Path $workspace 'assets/cue-7.wav'
    $bytes=[IO.File]::ReadAllBytes($audio); Check ($bytes.Length -gt 46) 'audio PCM fixture'
    $oldAudio=Digest $audio; $bytes[44]=$bytes[44] -bxor 1; [IO.File]::WriteAllBytes($audio,$bytes)
    Check ((Digest $audio) -ne $oldAudio) 'edited audio asset bytes'
    $editedPack=Join-Path $Evidence 'edited.fxpack'
    $null=Invoke-Pack @('pack',$Bundle,$workspace,$editedPack)
    $edited=Join-Path $Evidence 'edited installed é'
    $null=Invoke-Pack @('unpack',$editedPack,$edited)
    $null=Invoke-Pack @('validate',$edited)
    # Real checked source, fixed-step inspection, live body/asset publication,
    # cancellation and owner EOF inside one persistent frozen host process.
    $script:key=''; $random=New-Object byte[] 32
    $rng=[Security.Cryptography.RandomNumberGenerator]::Create(); $rng.GetBytes($random); $rng.Dispose()
    $script:key=($random|ForEach-Object {$_.ToString('x2')}) -join ''
    $si=New-Object Diagnostics.ProcessStartInfo
    $si.FileName=Join-Path $edited 'fluxr-game-pack.exe'
    $si.Arguments='launch "'+$edited+'" "'+$cache+'" authoring'
    $si.UseShellExecute=$false; $si.CreateNoWindow=$true
    $si.RedirectStandardInput=$true; $si.RedirectStandardOutput=$true; $si.RedirectStandardError=$true
    $si.StandardOutputEncoding=$utf8; $si.StandardErrorEncoding=$utf8
    $si.EnvironmentVariables['FLUXR_AUTHOR_KEY_HEX']=$script:key
    $script:hostProcess=Start-Utf8Process $si
    $errorRead=$script:hostProcess.StandardError.ReadToEndAsync()
    $null=Request 'connect' @{}
    $w=(Request 'tools' @{op='spawn';project='game';seed=7}).world
    $inspection=Request 'tools' @{op='inspect';expected=$w;query=@{kind='state';path=@();offset=0;limit=64}}
    Check ($inspection.items.Count -gt 0) 'actual state inspection'
    $patch=Request 'author' @{op='prepare_patch';expected=$w;edits=@(@{receiver=$null;name='player_speed';tail='ret 0.20f'});state_revision=$null}
    $pub=Request 'author' @{op='publish';expected=$w;artifact=$patch.artifact}
    Check $pub.accepted 'live checked gameplay patch accepted'
    $w=(Request 'tools' @{op='observe';world=$w}).world
    $asset=Request 'author' @{op='asset';expected=$w;operation=@{op='request';asset_id=7;source=@{path='cue-7.wav';format='Audio';semantic=$true;clips=@();anchors=@()}}}
    $deadline=[DateTime]::UtcNow.AddSeconds(20)
    do { $receipt=(Request 'author' @{op='asset';expected=$w;operation=@{op='observe';ticket=$asset.ticket}}).receipt
        Check ([DateTime]::UtcNow -lt $deadline) 'asset import deadline'
        if ($receipt.status -eq 'Loading') { Start-Sleep -Milliseconds 10 }
    } while ($receipt.status -eq 'Loading')
    Check ($receipt.status -eq 'Ready') 'edited audio ready'
    $oldGeneration=$w.resource_generation
    $w=(Request 'author' @{op='asset';expected=$w;operation=@{op='publish';ticket=$asset.ticket}}).world
    Check ($w.resource_generation -ne $oldGeneration) 'atomic asset generation publication'
    $job=Request 'tools' @{op='step';expected=$w;ticks=128}
    $null=Request 'tools' @{op='cancel';ticket=$job.ticket}
    $deadline=[DateTime]::UtcNow.AddSeconds(20)
    do { $poll=Request 'tools' @{op='poll';ticket=$job.ticket}; Check ([DateTime]::UtcNow -lt $deadline) 'ticket retirement deadline' } while ($poll.status -in @('pending','cancelrequested','completionunknown'))
    Check ($poll.status -in @('cancelled','completed')) 'truthful cancellation race outcome'
    $null=Request 'tools' @{op='release';ticket=$job.ticket}
    $w=(Request 'tools' @{op='observe';world=$w}).world
    $null=Request 'tools' @{op='destroy';expected=$w}
    $null=Request 'disconnect' @{}
    $script:hostProcess.StandardInput.Close()
    Check ($script:hostProcess.WaitForExit(10000)) 'normal owner EOF cleanup'
    $trace=$errorRead.GetAwaiter().GetResult()
    Save 'persistent-host.json' @{launcher_pid=$script:hostProcess.Id;exit_code=$script:hostProcess.ExitCode;trace=$trace;requests=$script:requests;host_sha256=$hostDigest}
    Check ($script:hostProcess.ExitCode -eq 0) ('persistent host exited zero: '+$trace)
    $events=@($trace -split "`n"|Where-Object {$_}|ForEach-Object {$_|ConvertFrom-Json})
    $starts=@($events|Where-Object event -eq 'game_host_started'); $ends=@($events|Where-Object event -eq 'game_host_exited')
    Check ($starts.Count -eq 1 -and $ends.Count -eq 1 -and $starts[0].pid -eq $ends[0].pid -and $ends[0].unchanged) 'one unchanged live game process through edits'
    Negative 'corrupt-file' {param($c) [IO.File]::AppendAllText((Join-Path $c 'game/game.fluxr'),'corrupt')} 'digest_mismatch'
    Negative 'missing-file' {param($c) Remove-Item -LiteralPath (Join-Path $c 'game/game.fluxr')} 'digest_mismatch|missing'
    Negative 'version' {param($c) Manifest-Edit $c {param($m) $m.semantic_version=99}} 'incompatible'
    Negative 'target' {param($c) Manifest-Edit $c {param($m) $m.target='unqualified-target'}} 'incompatible'
    Negative 'unsafe' {param($c) Manifest-Edit $c {param($m) $m.files[0].path='../escape'}} 'unsafe_path'
    Negative 'superscript-device' {param($c) Manifest-Edit $c {param($m) $m.files[0].path='COM².txt'}} 'unsafe_path'
    Negative 'duplicate' {param($c) Manifest-Edit $c {param($m) $m.files=@($m.files)+@($m.files[0])}} 'duplicate_path'
    Negative 'case-collision' {param($c) Manifest-Edit $c {param($m) $m.files[1].path=$m.files[0].path.ToUpperInvariant()}} 'duplicate_path'
    Negative 'oversized' {param($c) Manifest-Edit $c {param($m) $m.files[0].bytes=536870913}} 'size_limit'
    Negative 'count' {param($c) Manifest-Edit $c {param($m) $m.files=@($m.files[0])*2049}} 'size_limit'
    Negative 'partial' {param($c) Manifest-Edit $c {param($m) $m.files=@($m.files|Where-Object path -ne 'game/game.fluxr')}} 'missing_entry|size_limit'
    $native=Join-Path $Evidence 'native-needed'; Copy-Item -LiteralPath $workspace -Destination $native -Recurse
    $gameManifest=Join-Path $native 'game.json'; $g=Get-Content $gameManifest -Raw|ConvertFrom-Json; $g.required_capabilities+=@('new.native.extension'); [IO.File]::WriteAllText($gameManifest,(Json $g),$utf8)
    $rejectedPack=Join-Path $Evidence 'must-not-exist.fxpack'
    $schemaGame=Join-Path $Evidence 'schema-negative'; Copy-Item -LiteralPath $workspace -Destination $schemaGame -Recurse
    $schemaPath=Join-Path $schemaGame 'state-schema.json'
    foreach($schemaText in @('{','{"id":"different@v1","shape":"bool"}','{"id":"relay-yard@v1","shape":"bool"}')) {
        [IO.File]::WriteAllText($schemaPath,$schemaText,$utf8)
        $r=Invoke-Pack @('pack',$Bundle,$schemaGame,$rejectedPack) 1
        Check ($r.stderr -match 'state_schema' -and !(Test-Path $rejectedPack)) 'malformed/incompatible schema rejected by actual host before archive publication'
        Check ($r.stderr -notmatch 'game_host_started') 'schema failure never starts gameplay'
    }
    $r=Invoke-Pack @('pack',$Bundle,$native,$rejectedPack) 1
    Check ($r.stderr -match 'host_rebuild_required' -and !(Test-Path $rejectedPack)) 'explicit native capability rebuild diagnostic'
    $g.required_capabilities=@($g.required_capabilities|Where-Object {$_ -ne 'new.native.extension'}); $g.native_identity='different-native-build'; [IO.File]::WriteAllText($gameManifest,(Json $g),$utf8)
    $r=Invoke-Pack @('pack',$Bundle,$native,$rejectedPack) 1
    Check ($r.stderr -match 'host_rebuild_required') 'native identity rebuild required'
    $g.native_identity=(Get-Content (Join-Path $Bundle 'game/game.json') -Raw|ConvertFrom-Json).native_identity
    [IO.File]::WriteAllText($gameManifest,(Json $g),$utf8)
    [IO.File]::AppendAllText((Join-Path $native 'game.fluxr'),"`nnative-fn foreign 0 usize 1 tail int 1usize`n",$utf8)
    $r=Invoke-Pack @('pack',$Bundle,$native,$rejectedPack) 1
    Check ($r.stderr -match 'host_rebuild_required') 'actual native declaration rebuild required'
    [IO.File]::WriteAllText($source,'fluxr 1'+"`n"+'fn broken 0 int ret true'+"`n",$utf8)
    $r=Invoke-Pack @('pack',$Bundle,$workspace,$rejectedPack) 1
    Check ($r.stderr -match 'checked_source_rejected') 'authoritative structured diagnostics'
    $badArchive=Join-Path $Evidence 'trailing.fxpack'; Copy-Item -LiteralPath $a -Destination $badArchive
    $s=[IO.File]::OpenWrite($badArchive); $null=$s.Seek(0,[IO.SeekOrigin]::End); $s.WriteByte(1); $s.Dispose()
    $badOut=Join-Path $Evidence 'bad-extract'
    $r=Invoke-Pack @('unpack',$badArchive,$badOut) 1
    Check ($r.stderr -match 'trailing' -and !(Test-Path $badOut)) 'atomic extraction failure'
    $truncated=Join-Path $Evidence 'truncated.fxpack'; Copy-Item -LiteralPath $a -Destination $truncated
    $s=[IO.File]::OpenWrite($truncated); $s.SetLength(40); $s.Dispose()
    $null=Invoke-Pack @('unpack',$truncated,$badOut) 1
    Check (!(Test-Path $badOut)) 'truncated archive never published'
    $hard=Join-Path $Evidence 'negative-hardlink'; Copy-Item -LiteralPath $Bundle -Destination $hard -Recurse
    New-Item -ItemType HardLink -Path (Join-Path $hard 'extra-link.txt') -Target (Join-Path $hard 'game/game.fluxr')|Out-Null
    $r=Invoke-Pack @('validate',$hard) 1
    Check ($r.stderr -match 'hard link') 'regular hard links rejected; fixture retained as evidence'
    $cancel=Join-Path $Evidence 'cancel.request'; [IO.File]::WriteAllText($cancel,'cancel')
    $env:FLUXR_PACK_CANCEL_FILE=$cancel
    try { $r=Invoke-Pack @('archive',$Bundle,$rejectedPack) 1; Check ($r.stderr -match 'cancelled') 'cooperative package cancellation' } finally { Remove-Item Env:FLUXR_PACK_CANCEL_FILE }
    Check (!(Test-Path $rejectedPack)) 'cancelled output absent'
    Check (@(Get-ChildItem -LiteralPath $Evidence -Directory -Force -Filter '.fluxr-pack-*').Count -eq 0) 'owned staging cleanup'
    Check (@(Get-ChildItem -LiteralPath $cache -Force).Count -eq 0) 'external cache retired after EOF'
    Check ((Digest (Join-Path $Bundle 'distribution.json')) -eq $original -and (Digest (Join-Path $Bundle 'runtime/fluxr-game-host.exe')) -eq $hostDigest) 'installation unchanged'
    Save 'result.json' @{status='passed';commands=$script:counter;author_requests=$script:requests;host_sha256=$hostDigest;utility_sha256=$toolDigest;archive_sha256=(Digest $a);archive_bytes=(Get-Item $a).Length;manifest=(Get-Content (Join-Path $Bundle 'distribution.json') -Raw|ConvertFrom-Json);clean_environment_proof='supplied separately by disposable-target orchestration';sentinel_audit=[bool]$SentinelAudit}
    Write-Output 'Offline product workflow passed; environment qualification remains separately evidenced.'
} catch {
    Save 'failed.json' @{status='failed';message=$_.Exception.Message;command_count=$script:counter;requests=$script:requests}
    throw
} finally {
    if (Get-Variable hostProcess -Scope Script -ErrorAction SilentlyContinue) {
        if (!$script:hostProcess.HasExited) { $script:hostProcess.StandardInput.Close(); if (!$script:hostProcess.WaitForExit(10000)) { $script:hostProcess.Kill(); $script:hostProcess.WaitForExit() } }
    }
    $script:key=$null
}
