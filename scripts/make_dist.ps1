# 配布用 zip を dist\ に作る(GitHub の Releases に添付する)。
# 使い方(プロジェクトのフォルダで): powershell -ExecutionPolicy Bypass -File scripts\make_dist.ps1
# 中身: reExplorer.exe、README.md、LICENSE、THIRD-PARTY-LICENSES.txt
# -WithOfficePeek を付けると、隣の re-office-peak\dist にある最新の zip から office-peek.exe とライセンス文も入れる。
param([switch]$WithOfficePeek)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$name = "reExplorer-$version-windows-x64"

# exe にはソースの場所が残る。ユーザー名が入らないよう、ユーザーのフォルダを別の名前に置き換える。
$env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=C:\build"
try { cargo build --release --locked } finally { Remove-Item Env:CARGO_ENCODED_RUSTFLAGS }
if ($LASTEXITCODE -ne 0) { throw "ビルドに失敗しました" }

# 置き換えの漏れがあれば、配布物を作らずに止める。
$bytes = [IO.File]::ReadAllBytes("$PWD\target\release\reExplorer.exe")
foreach ($encoding in 'iso-8859-1', 'utf-16') {
    $text = [Text.Encoding]::GetEncoding($encoding).GetString($bytes)
    if ($text.IndexOf($env:USERPROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        throw "exe にユーザーのフォルダ名が残っています ($encoding)"
    }
}

# エクスプローラーは同じ場所の exe のアイコンを覚えていて、作り直しても古い絵を出すことがある。変わったことを知らせる。
$shell = Add-Type -PassThru -Namespace Dist -Name Shell -MemberDefinition @'
[DllImport("shell32.dll", CharSet = CharSet.Unicode)]
public static extern void SHChangeNotify(int id, uint flags, string path, IntPtr unused);
'@
$shell::SHChangeNotify(0x2000, 0x1005, (Resolve-Path target\release\reExplorer.exe).Path, [IntPtr]::Zero)  # SHCNE_UPDATEITEM
$shell::SHChangeNotify(0x08000000, 0x1000, $null, [IntPtr]::Zero)  # SHCNE_ASSOCCHANGED(アイコンの読み直し)

$stage = "dist\$name"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null
py -3 -I scripts\third_party_licenses.py "$stage\THIRD-PARTY-LICENSES.txt"
if ($LASTEXITCODE -ne 0) { throw "ライセンス文をまとめられませんでした" }
Copy-Item target\release\reExplorer.exe, README.md, LICENSE $stage

# 同じフォルダにあれば、reExplorer はそれを「Office Peek で開く」に使う。
if ($WithOfficePeek) {
    $peek = Get-ChildItem ..\re-office-peak\dist\office-peek-*-windows-x64.zip |
        Sort-Object { [version]($_.Name -replace '^office-peek-([\d.]+)-.*$', '$1') } | Select-Object -Last 1
    if (-not $peek) { throw "..\re-office-peak\dist に office-peek の zip がありません" }
    $extracted = "dist\office-peek-extracted"
    if (Test-Path $extracted) { Remove-Item -Recurse -Force $extracted }
    Expand-Archive $peek.FullName $extracted
    foreach ($file in @{ from = 'office-peek.exe'; to = 'office-peek.exe' },
                      @{ from = 'LICENSE'; to = 'office-peek-LICENSE.txt' },
                      @{ from = 'THIRD-PARTY-LICENSES.txt'; to = 'office-peek-THIRD-PARTY-LICENSES.txt' }) {
        $found = Get-ChildItem $extracted -Recurse -File -Filter $file.from | Select-Object -First 1
        if (-not $found) { throw "$($peek.Name) に $($file.from) がありません" }
        Copy-Item $found.FullName "$stage\$($file.to)"
    }
    Remove-Item -Recurse -Force $extracted
    "同梱: $($peek.Name)"
}

$zip = "dist\$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip
Remove-Item -Recurse -Force $stage
"{0}  {1:N0} bytes" -f $zip, (Get-Item $zip).Length
