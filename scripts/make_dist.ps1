# 配布用 zip を dist\ に作る(GitHub の Releases に添付する)。
# 使い方(プロジェクトのフォルダで): powershell -ExecutionPolicy Bypass -File scripts\make_dist.ps1
# 中身: reExplorer.exe、README.md、LICENSE、THIRD-PARTY-LICENSES.txt
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
$name = "reExplorer-$version-windows-x64"

cargo build --release --locked
if ($LASTEXITCODE -ne 0) { throw "ビルドに失敗しました" }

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

$zip = "dist\$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path $stage -DestinationPath $zip
Remove-Item -Recurse -Force $stage
"{0}  {1:N0} bytes" -f $zip, (Get-Item $zip).Length
