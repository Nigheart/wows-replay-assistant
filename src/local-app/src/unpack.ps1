$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$archive = [System.IO.Compression.ZipFile]::OpenRead($env:WBR_ZIP)
try {
    $total = 0
    if ($archive.Entries.Count -gt 512) { throw 'Too many entries' }
    foreach ($item in $archive.Entries) {
        $total += $item.Length
        if ($total -gt 536870912 -or $item.FullName -cnotmatch '\A(wbr-local\.exe|wbr-core-cli\.exe|release\.json|constants/[0-9]+\.json|licenses/(replay-lite|wows-toolkit)\.txt|使用说明\.txt)\z') { throw 'Bad package' }
        $path = [IO.Path]::Combine($env:WBR_STAGE, $item.FullName)
        [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path)) | Out-Null
        [IO.Compression.ZipFileExtensions]::ExtractToFile($item, $path, $false)
    }
} finally { $archive.Dispose() }
