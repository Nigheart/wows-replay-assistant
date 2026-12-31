$ErrorActionPreference = 'Stop'
if (Get-Process -Name WorldOfWarships,WorldOfWarships64 -ErrorAction SilentlyContinue) { exit 2 }
foreach ($exe in @($env:WBR_LAUNCHER, $env:WBR_CLIENT)) {
    $signature = Get-AuthenticodeSignature -LiteralPath $exe
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.GetNameInfo('SimpleName', $false) -ne 'Wargaming Group Limited') { exit 1 }
}
if (Get-Process -Name WorldOfWarships,WorldOfWarships64 -ErrorAction SilentlyContinue) { exit 2 }
exit 0
