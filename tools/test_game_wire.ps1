param([Parameter(Mandatory=$true)][string]$Probe,[Parameter(Mandatory=$true)][string]$Output)
# Non-secret, fixed JSON only. No credentials or game state enter this probe.
$ErrorActionPreference='Stop'
$utf8=New-Object Text.UTF8Encoding($false)
$rows=@()
foreach($mode in @('default-writer','explicit-utf8-bytes')) {
    $si=New-Object Diagnostics.ProcessStartInfo
    $si.FileName=$Probe; $si.UseShellExecute=$false; $si.CreateNoWindow=$true
    $si.RedirectStandardInput=$true; $si.RedirectStandardOutput=$true
    $si.StandardOutputEncoding=$utf8
    $consoleEncoding=[Console]::InputEncoding.WebName
    if($mode -eq 'explicit-utf8-bytes') {
        $previous=[Console]::InputEncoding
        try {[Console]::InputEncoding=$utf8; $p=[Diagnostics.Process]::Start($si)}
        finally {[Console]::InputEncoding=$previous}
    } else {$p=[Diagnostics.Process]::Start($si)}
    $writer=$p.StandardInput; $writerEncoding=$writer.Encoding.WebName; $preambleBytes=$writer.Encoding.GetPreamble().Length
    $line='{"protocol":"public-wire-probe-v1","request_id":"encoding-probe"}'
    if($mode -eq 'default-writer') {$writer.WriteLine($line);$writer.Flush()}
    else {$bytes=$utf8.GetBytes($line+"`n");$writer.BaseStream.Write($bytes,0,$bytes.Length);$writer.BaseStream.Flush()}
    $writer.Close()
    $result=$p.StandardOutput.ReadToEndAsync()
    if(!$p.WaitForExit(10000)){$p.Kill();$p.WaitForExit();throw 'Wire probe deadline'}
    if($p.ExitCode){throw 'Wire probe failed'}
    $row=@{mode=$mode;console_input_encoding=$consoleEncoding;writer_encoding=$writerEncoding;writer_preamble_bytes=$preambleBytes;observation=($result.GetAwaiter().GetResult()|ConvertFrom-Json)}
    $rows+=,$row
    if($mode -eq 'explicit-utf8-bytes' -and (!$row.observation.json_valid -or $row.observation.utf8_bom -or $row.observation.request_id -ne 'encoding-probe')){throw 'Explicit UTF-8 wire bytes failed'}
}
[IO.File]::WriteAllText($Output,(ConvertTo-Json -InputObject $rows -Depth 10),$utf8)
