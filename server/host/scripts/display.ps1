param([Parameter(Mandatory)][string]$RequestFile,[Parameter(Mandatory)][string]$OutputFile)
$ErrorActionPreference='Stop'
$utf8=New-Object Text.UTF8Encoding $false
$root=Join-Path $env:ProgramData 'RHRemoteHost'
try {
    foreach($path in @($RequestFile,$OutputFile)) {if([IO.Path]::GetDirectoryName([IO.Path]::GetFullPath($path)) -ne $root){throw 'Display worker paths must remain in its protected data directory.'}}
    $request=[IO.File]::ReadAllText($RequestFile)|ConvertFrom-Json
    if($request.mode -notin @('list','auto','physical','virtual')){throw 'Unknown display mode.'}
    . (Join-Path $PSScriptRoot 'displayconfig.ps1')
    $inputDesktop=[RhDisplayConfig]::SyncInputDesktop()
    $ownedFile=Join-Path $root 'owned-monitor.json'
    $owned=if(Test-Path -LiteralPath $ownedFile){[IO.File]::ReadAllText($ownedFile)|ConvertFrom-Json}else{$null}
    $ownedIsSudoVda=($owned -and $owned.driver -eq 'sudovda' -and $owned.device_id)
    function CaptureOrder {
        $path=Join-Path $root ('capture-'+[guid]::NewGuid().ToString('N')+'.json')
        try {$process=Start-Process -FilePath (Join-Path (Split-Path $PSScriptRoot -Parent) 'RHRemoteHost.exe') -ArgumentList @('--capture-order',('"'+$path+'"')) -WindowStyle Hidden -Wait -PassThru
            if($process.ExitCode -ne 0 -or -not(Test-Path -LiteralPath $path)){throw 'Unable to enumerate Sunshine-compatible capture outputs.'}
            $capture=[IO.File]::ReadAllText($path)|ConvertFrom-Json;$script:captureDiagnostics=@($capture.diagnostics);return @($capture.names)
        } finally {if(Test-Path -LiteralPath $path){Remove-Item -LiteralPath $path -Force}}
    }
    function Inventory {
        $paths=@([RhDisplayConfig]::Query())
        if($paths.Count -eq 0){return}
        $order=@(CaptureOrder)
        @($paths|ForEach-Object {
            $p=$_;$index=[Array]::IndexOf($order,$p.GdiDeviceName)
            $rawId=if($null -ne $p.MonitorDevicePath){[string]$p.MonitorDevicePath}else{''}
            $normalized=$rawId.Replace('#','\').ToLowerInvariant()
            $isOwned=($ownedIsSudoVda -and -not[string]::IsNullOrWhiteSpace($rawId) -and $normalized.Contains(([string]$owned.device_id).Replace('#','\').ToLowerInvariant()))
            $adapter=$p.AdapterDevicePath -replace '^\\\\\?\\','' -replace '#\{[^}]+\}$','' -replace '#','\'
            $hardware=@((Get-ItemProperty -LiteralPath ('Registry::HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Enum\'+$adapter) -Name HardwareID -ErrorAction SilentlyContinue).HardwareID) -join ' '
            $virtual=($isOwned -or $hardware -match '(?i)sudovda|sudomaker|parsec|iddsample|virtualdisplay')
            $forcedAvailability=(([uint32]$p.TargetStatusFlags) -band 0x1C) -ne 0
            $usableTarget=$p.TargetAvailable -and (-not[string]::IsNullOrWhiteSpace($rawId)) -and ($virtual -or -not $forcedAvailability)
            [pscustomobject]@{id=$rawId;name=$p.MonitorName;gdi=$p.GdiDeviceName;captureIndex=($index+1);available=($usableTarget -and $index -ge 0);virtual=[bool]$virtual;owned=[bool]$isOwned;width=[int]$p.SourceWidth;height=[int]$p.SourceHeight;x=[int]$p.PositionX;y=[int]$p.PositionY;rotation=$p.Rotation;refreshNumerator=$p.RefreshNumerator;refreshDenominator=$p.RefreshDenominator;primary=($p.PositionX -eq 0 -and $p.PositionY -eq 0)}
        })
    }
    $displays=@(Inventory);$selected=$null
    if($request.mode -eq 'physical'){
        $selected=@($displays|Where-Object {$_.available -and $_.id -eq $request.displayId})|Select-Object -First 1
        if(-not $selected){throw 'The selected monitor is unavailable. Refresh the monitor list.'}
    } elseif($request.mode -eq 'auto'){
        $selected=@($displays|Where-Object {$_.available -and -not $_.virtual}|Sort-Object @{Expression='primary';Descending=$true},captureIndex)|Select-Object -First 1
    }
    if($request.mode -ne 'list' -and -not $selected){
        if($displays.Count -eq 0){
            $result=@{ok=$true;needsSudoVda=$true;beforePhysicals=@()}
            [IO.File]::WriteAllText($OutputFile,($result|ConvertTo-Json -Compress),$utf8)
            return
        }
        throw 'Virtual display preparation is handled natively via SudoVDA inside RHRemoteHost.'
    }
    $settingsFile=Join-Path $root 'host-settings.json'
    $sunshineRoot=if(Test-Path -LiteralPath $settingsFile){([IO.File]::ReadAllText($settingsFile)|ConvertFrom-Json).sunshineConfig}else{Join-Path $env:ProgramFiles 'Sunshine\config'}
    $sunshineConfig=Join-Path $sunshineRoot 'sunshine.conf'
    $configuredOutput=if(Test-Path -LiteralPath $sunshineConfig){@([IO.File]::ReadAllLines($sunshineConfig)|Where-Object {$_ -match '^\s*output_name\s*='}|Select-Object -Last 1) -join ''}else{'unknown'}
    $initialCaptureIndex=if(-not $configuredOutput -or $configuredOutput -match '^\s*output_name\s*=\s*$'){1}else{0}
    $result=@{ok=$true;schema='rhremote.displays/v1';displays=@($displays);selected=$selected;created=$false;captureDiagnostics=@($script:captureDiagnostics);inputDesktop=$inputDesktop;initialCaptureIndex=$initialCaptureIndex}
} catch {
    $result=@{ok=$false;error=$_.Exception.Message}
}
[IO.File]::WriteAllText($OutputFile,($result|ConvertTo-Json -Depth 6 -Compress),$utf8)
