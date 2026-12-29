# Instala Reproductor para el usuario actual (no necesita administrador).
#   powershell -ExecutionPolicy Bypass -File instalar.ps1
#   powershell -ExecutionPolicy Bypass -File instalar.ps1 -Desinstalar
param([switch]$Desinstalar)
$ErrorActionPreference = 'Stop'

$destino = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Programs\Reproductor'
$acceso = Join-Path ([Environment]::GetFolderPath('Programs')) 'Reproductor.lnk'
$archivos = 'reproductor.exe', 'yt-dlp.exe', 'config.txt'

if ($Desinstalar) {
    foreach ($a in $archivos) {
        $ruta = Join-Path $destino $a
        if (Test-Path -LiteralPath $ruta) { Remove-Item -LiteralPath $ruta }
    }
    if (Test-Path -LiteralPath $acceso) { Remove-Item -LiteralPath $acceso }
    # La carpeta solo se quita si quedó vacía.
    if ((Test-Path -LiteralPath $destino) -and -not (Get-ChildItem -LiteralPath $destino -Force)) {
        Remove-Item -LiteralPath $destino
    }
    'Reproductor desinstalado.'
    return
}

$exe = Join-Path $PSScriptRoot 'reproductor.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw 'No encuentro reproductor.exe junto a este script.' }
New-Item -ItemType Directory -Force $destino | Out-Null
Copy-Item -LiteralPath $exe -Destination $destino -Force
$s = (New-Object -ComObject WScript.Shell).CreateShortcut($acceso)
$s.TargetPath = Join-Path $destino 'reproductor.exe'
$s.WorkingDirectory = $destino
$s.Save()
'Listo: busca "Reproductor" en el menú Inicio.'
