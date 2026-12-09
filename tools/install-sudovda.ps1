param(
    [string]$DriverDirectory = '',
    [switch]$LibraryOnly
)
$ErrorActionPreference = 'Stop'

function Get-SudoVdaExpectedVersion([string]$InfPath) {
    $raw = [IO.File]::ReadAllText($InfPath)
    if ($raw -match 'DriverVer\s*=\s*[^,\r\n]+,\s*([0-9]+\.[0-9]+\.[0-9]+\.[0-9]+)') {
        return $Matches[1].Trim()
    }
    return ''
}

function Get-SudoVdaAdapter {
    @(Get-CimInstance Win32_PnPEntity -Filter "PNPClass='Display'" | Where-Object {
        ($_.HardwareID | Where-Object { $_ -match '(?i)^root\\sudomaker\\sudovda$' }).Count -gt 0
    })
}

function Install-SudoVdaDriver {
    param([Parameter(Mandatory)][string]$DriverDirectory)
    if (-not ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Installing or enabling the SudoVDA virtual display driver requires administrator PowerShell.'
    }
    $dir = [IO.Path]::GetFullPath($DriverDirectory)
    foreach ($req in @('SudoVDA.inf', 'SudoVDA.dll', 'sudovda.cat', 'sudovda.cer', 'nefconc.exe')) {
        $p = Join-Path $dir $req
        if (-not (Test-Path -LiteralPath $p -PathType Leaf)) {
            throw ('Missing SudoVDA driver file: ' + $p)
        }
    }
    $inf = Join-Path $dir 'SudoVDA.inf'
    $cer = Join-Path $dir 'sudovda.cer'
    $nefcon = Join-Path $dir 'nefconc.exe'
    $expectedVer = Get-SudoVdaExpectedVersion $inf
    $existing = @(Get-SudoVdaAdapter)
    if ($existing.Count -eq 1 -and $existing[0].ConfigManagerErrorCode -eq 0 -and $expectedVer) {
        $signed = Get-CimInstance Win32_PnPSignedDriver -Filter ("DeviceID='" + $existing[0].DeviceID.Replace("'", "''") + "'") -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($signed -and $signed.DriverVersion -eq $expectedVer) {
            return [pscustomobject]@{ installed = $true; action = 'already-present'; deviceId = [string]$existing[0].DeviceID; version = $expectedVer }
        }
    }
    if ($existing.Count -eq 1 -and $existing[0].ConfigManagerErrorCode -eq 22) {
        $pnputil = Join-Path $env:SystemRoot 'System32\pnputil.exe'
        $null = & $pnputil /enable-device $existing[0].DeviceID
        if ($LASTEXITCODE -eq 0) {
            $afterEnable = @(Get-SudoVdaAdapter | Where-Object { $_.ConfigManagerErrorCode -eq 0 })
            if ($afterEnable.Count -ge 1) {
                $signed = Get-CimInstance Win32_PnPSignedDriver -Filter ("DeviceID='" + $afterEnable[0].DeviceID.Replace("'", "''") + "'") -ErrorAction SilentlyContinue | Select-Object -First 1
                if (-not $expectedVer -or ($signed -and $signed.DriverVersion -eq $expectedVer)) {
                    return [pscustomobject]@{ installed = $true; action = 'enabled'; deviceId = [string]$afterEnable[0].DeviceID; version = [string]$signed.DriverVersion }
                }
            }
        }
    }
    $certutil = Join-Path $env:SystemRoot 'System32\certutil.exe'
    & $certutil -addstore -f root $cer | Out-Null
    if ($LASTEXITCODE -ne 0) { throw ('Failed to trust SudoVDA root certificate (' + $LASTEXITCODE + ').') }
    & $certutil -addstore -f TrustedPublisher $cer | Out-Null
    if ($LASTEXITCODE -ne 0) { throw ('Failed to trust SudoVDA publisher certificate (' + $LASTEXITCODE + ').') }
    $classGuid = '4D36E968-E325-11CE-BFC1-08002BE10318'
    $null = & $nefcon --remove-device-node --hardware-id 'root\sudomaker\sudovda' --class-guid $classGuid 2>&1
    & $nefcon --create-device-node --class-name Display --class-guid $classGuid --hardware-id 'root\sudomaker\sudovda' | Out-Null
    if ($LASTEXITCODE -ne 0) { throw ('Failed to create SudoVDA device node (' + $LASTEXITCODE + ').') }
    & $nefcon --install-driver --inf-path $inf | Out-Null
    if ($LASTEXITCODE -ne 0) { throw ('Failed to install SudoVDA driver (' + $LASTEXITCODE + ').') }
    for ($i = 0; $i -lt 15; $i++) {
        $ready = @(Get-SudoVdaAdapter | Where-Object { $_.ConfigManagerErrorCode -eq 0 })
        if ($ready.Count -ge 1) {
            return [pscustomobject]@{ installed = $true; action = 'installed'; deviceId = [string]$ready[0].DeviceID; version = $expectedVer }
        }
        Start-Sleep -Milliseconds 300
    }
    throw 'SudoMaker Virtual Display Adapter did not report ConfigManagerErrorCode=0 after installation.'
}

if (-not $LibraryOnly) {
    if (-not $DriverDirectory) {
        foreach ($candidate in @(
            (Join-Path $PSScriptRoot 'drivers\sudovda'),
            (Join-Path (Split-Path $PSScriptRoot -Parent) 'server\drivers\sudovda'),
            (Join-Path (Split-Path $PSScriptRoot -Parent) 'dist\host\drivers\sudovda')
        )) {
            if (Test-Path -LiteralPath (Join-Path $candidate 'SudoVDA.inf')) {
                $DriverDirectory = $candidate
                break
            }
        }
    }
    if (-not $DriverDirectory) { throw 'Cannot locate SudoVDA driver directory.' }
    Install-SudoVdaDriver -DriverDirectory $DriverDirectory | ConvertTo-Json -Compress
}
