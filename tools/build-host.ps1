param([string]$Toolchain='1.92.0',[switch]$Release)
$ErrorActionPreference='Stop'
$repo=Split-Path $PSScriptRoot -Parent
$cargoTarget=if($env:CARGO_TARGET_DIR){[IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)}else{Join-Path $repo 'target'}
Push-Location $repo
try {
    $arguments=@('build','-p','rhremote-host','--locked','-j4');$configuration='debug'
    if($Release){$arguments+='--release';$configuration='release'}
    & cargo "+$Toolchain" @arguments;if($LASTEXITCODE -ne 0){throw 'RHRemoteHost build failed.'}
    $out=Join-Path $repo 'dist/host';New-Item -ItemType Directory -Force -Path $out|Out-Null
    Copy-Item -LiteralPath (Join-Path $cargoTarget "$configuration/RHRemoteHost.exe") -Destination $out -Force
    Copy-Item -LiteralPath (Join-Path $repo 'server/host/scripts') -Destination $out -Recurse -Force
    $staleAmyuni=Join-Path $out 'scripts/amyuni-vdd.ps1'
    if(Test-Path -LiteralPath $staleAmyuni){Remove-Item -LiteralPath $staleAmyuni -Force}
    $driversOut=Join-Path $out 'drivers'
    New-Item -ItemType Directory -Force -Path $driversOut|Out-Null
    Copy-Item -LiteralPath (Join-Path $repo 'server/drivers/sudovda') -Destination $driversOut -Recurse -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'install-sudovda.ps1') -Destination $out -Force
    $assemblyStage=Join-Path ([IO.Path]::GetTempPath()) ('rhremote-display-assembly-'+[guid]::NewGuid().ToString('N'))
    & (Join-Path $env:WINDIR 'System32/WindowsPowerShell/v1.0/powershell.exe') -NoProfile -NonInteractive -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'compile-displayconfig.ps1') -ScriptPath (Join-Path $out 'scripts/displayconfig.ps1') -OutputDirectory $assemblyStage
    if($LASTEXITCODE-ne0){throw 'Display configuration assembly compilation failed'}
    foreach($file in @('RhDisplayConfig.dll','RhDisplayConfig.assembly.json')){Copy-Item -LiteralPath (Join-Path $assemblyStage $file) -Destination (Join-Path $out 'scripts') -Force}
    foreach($name in @('install-host.ps1','uninstall-host.ps1')){Copy-Item -LiteralPath (Join-Path $PSScriptRoot $name) -Destination $out -Force}
    Get-FileHash -LiteralPath (Join-Path $out 'RHRemoteHost.exe') -Algorithm SHA256|Select-Object Path,Hash
    try{& (Join-Path $PSScriptRoot 'clean-build-artifacts.ps1') -Apply -Protect @($out) | Out-Null}catch{Write-Warning ('Artifact retention deferred: '+$_.Exception.Message)}
}finally{Pop-Location}
