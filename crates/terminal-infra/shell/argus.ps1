if ($global:__argus) { return }
$global:__argus = @{ Prompt = $function:prompt; Esc = [char]27; Bel = [char]7; Native = $global:LASTEXITCODE }
function global:prompt {
    $ok = $global:?
    $native = $global:LASTEXITCODE
    $e = $global:__argus.Esc
    $b = $global:__argus.Bel
    $code = if ($ok) { 0 } elseif ($native -and $native -ne $global:__argus.Native) { $native } else { 1 }
    $out = "$e]133;D;$code$b"
    $loc = $executionContext.SessionState.Path.CurrentLocation
    if ($loc.Provider.Name -eq 'FileSystem') {
        $path = ($loc.ProviderPath -replace '\\', '/') -replace '%', '%25'
        if (-not $path.StartsWith('/')) { $path = "/$path" }
        $out += "$e]7;file://$env:COMPUTERNAME$path$b"
    }
    [Console]::Write("$out$e]133;A$b")
    $text = & $global:__argus.Prompt
    $global:LASTEXITCODE = $native
    "$text$e]133;B$b"
}
if (Get-Command PSConsoleHostReadLine -ErrorAction Ignore) {
    $global:__argus.ReadLine = $function:PSConsoleHostReadLine
    function global:PSConsoleHostReadLine {
        $line = & $global:__argus.ReadLine
        $global:__argus.Native = $global:LASTEXITCODE
        [Console]::Write("$($global:__argus.Esc)]133;C$($global:__argus.Bel)")
        $line
    }
}
