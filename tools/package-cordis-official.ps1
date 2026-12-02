# Run on the Windows publishing account. Output is local; publishing is separate.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('official.start-bitrate','official.packet-size')][string]$Id,
    [Parameter(Mandatory)][ValidateRange(1,2147483647)][int]$Revision,
    [Parameter(Mandatory)][string]$OutputDirectory,
    [string]$KeyFile=(Join-Path $env:LOCALAPPDATA 'RHRemote-Publishing/server-update-rsa3072.xml')
)
$ErrorActionPreference='Stop'
$repo=Split-Path $PSScriptRoot -Parent
$directory=[IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)).FullName
$manifest=Join-Path $directory "$Id.r$Revision.json"
$signature=Join-Path $directory "$Id.r$Revision.sig"
$package=Join-Path $directory "$Id.rhmod"
foreach($target in @($package,$manifest,$signature)){if(Test-Path -LiteralPath $target){throw "Output already exists: $target"}}
$service,$permission=if($Id -eq 'official.start-bitrate'){@('stream.start-bitrate.v1','video.geometry')}else{@('stream.packet-size.v1','network.route-class')}
Push-Location -LiteralPath $repo
try {
    & cargo run --locked --quiet -p rhremote-cordis --example rhmod -- manifest $Id $Revision $service "client/modules/$Id.wat" $manifest $permission
    if($LASTEXITCODE -ne 0){throw 'Module manifest build failed'}
    $rsa=[Security.Cryptography.RSA]::Create()
    $keyBytes=$null
    try {
        $secret=Import-Clixml -LiteralPath $KeyFile
        $keyBytes=[Convert]::FromBase64String([Net.NetworkCredential]::new('',$secret).Password)
        $read=0
        $rsa.ImportPkcs8PrivateKey($keyBytes,[ref]$read)
        $trusted=[IO.File]::ReadAllBytes((Join-Path $repo 'server/update-keys/release-rsa3072-20261109.der'))
        if($read -ne $keyBytes.Length -or [Convert]::ToBase64String($rsa.ExportRSAPublicKey()) -cne [Convert]::ToBase64String($trusted)){throw 'Unexpected release signer'}
        $signed=$rsa.SignData([IO.File]::ReadAllBytes($manifest),[Security.Cryptography.HashAlgorithmName]::SHA256,[Security.Cryptography.RSASignaturePadding]::Pkcs1)
        $f=[IO.File]::Open($signature,[IO.FileMode]::CreateNew)
        try{$f.Write($signed);$f.Flush($true)}finally{$f.Dispose()}
    } finally {
        if($keyBytes){[Array]::Clear($keyBytes,0,$keyBytes.Length)}
        $rsa.Dispose()
    }
    & cargo run --locked --quiet -p rhremote-cordis --example rhmod -- seal-official $manifest $signature $package
    if($LASTEXITCODE -ne 0){throw 'Official signature or ABI validation failed'}
} finally {Pop-Location}
