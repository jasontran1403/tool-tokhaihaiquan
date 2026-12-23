# Script build nhanh ra .exe release trên Windows.
# Chạy trong PowerShell:    .\build.ps1

$ErrorActionPreference = "Stop"

Write-Host "==> Build release..." -ForegroundColor Cyan
cargo build --release

$exe = "target\release\tokhai_tool.exe"
if (-not (Test-Path $exe)) {
    Write-Host "Build thất bại." -ForegroundColor Red
    exit 1
}

$size = (Get-Item $exe).Length / 1MB
Write-Host "==> Thành công: $exe ($([math]::Round($size, 2)) MB)" -ForegroundColor Green

# Thử UPX nếu có
$upx = Get-Command upx -ErrorAction SilentlyContinue
if ($upx) {
    Write-Host "==> Đang nén UPX..." -ForegroundColor Cyan
    Copy-Item $exe "$exe.orig"
    & upx --best --lzma $exe | Out-Null
    $newSize = (Get-Item $exe).Length / 1MB
    Write-Host "==> Sau UPX: $([math]::Round($newSize, 2)) MB" -ForegroundColor Green
} else {
    Write-Host "==> (bỏ qua UPX — không tìm thấy upx trong PATH)" -ForegroundColor Yellow
}

# Dọn thư mục dist
$dist = "dist"
if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
New-Item -ItemType Directory -Path $dist | Out-Null

Copy-Item $exe "$dist\tokhai_tool.exe"
if (Test-Path "assets\font.ttf") {
    Copy-Item "assets\font.ttf" "$dist\font.ttf"
}
Copy-Item "README.md" "$dist\README.md"

Write-Host "==> Deploy package: $dist\" -ForegroundColor Green
Get-ChildItem $dist | Format-Table Name, Length -AutoSize
