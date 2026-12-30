param([Parameter(Mandatory)][string]$Tag,[Parameter(Mandatory)][int]$Build)
$ErrorActionPreference='Stop'
if ($Tag -notmatch '^v[0-9][0-9.beta-]*$' -or $Build -le 0) {throw '版本号无效'}
$root=(Resolve-Path "$PSScriptRoot/../..").Path
$file="WBR-Local-D$Build.zip"
$zip=Join-Path $root "dist/$file"
$sha=(Get-FileHash -LiteralPath $zip).Hash.ToLowerInvariant()
$repo='Nigheart/wows-replay-assistant'
$release=Invoke-RestMethod -Uri "https://api.github.com/repos/$repo/releases/tags/$Tag" -TimeoutSec 40
$asset=@($release.assets | Where-Object name -eq $file)
if($release.draft -or $release.tag_name -cne $Tag -or $asset.Count -ne 1 -or $asset[0].digest -cne "sha256:$sha" -or $asset[0].size -ne (Get-Item $zip).Length){throw '本地包与 GitHub Release 不匹配'}
$now=[DateTimeOffset]::UtcNow
$payload=[ordered]@{repo=$repo;issued=$now.ToUnixTimeSeconds();expires=$now.AddDays(120).ToUnixTimeSeconds();tag_name=$Tag;draft=$false;body=$release.body;assets=@(@{name=$file;size=$asset[0].size;digest="sha256:$sha"})} | ConvertTo-Json -Depth 6 -Compress
$key=[Security.Cryptography.CngKey]::Open('WBR.Desktop.Release.v1')
try{
 $public=$key.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob)
 if([Convert]::ToHexString($public) -cne [Convert]::ToHexString([IO.File]::ReadAllBytes("$root/src/local-app/src/update-public.bin"))){throw '公钥不匹配'}
 $signer=[Security.Cryptography.ECDsaCng]::new($key)
 try{$sig=$signer.SignData([Text.Encoding]::UTF8.GetBytes($payload),[Security.Cryptography.HashAlgorithmName]::SHA256)}finally{$signer.Dispose()}
}finally{$key.Dispose()}
$manifest=@{payload=$payload;signature=[Convert]::ToHexString($sig)} | ConvertTo-Json -Compress
[IO.File]::WriteAllText("$root/dist/latest.json",$manifest,[Text.UTF8Encoding]::new($false))
Write-Output "D$Build  $sha"
