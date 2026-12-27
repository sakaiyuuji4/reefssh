param([switch] $WithLoader)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (!(Test-Path -LiteralPath $compiler)) { throw 'The .NET Framework 4.x C# compiler is required.' }
$dist = Join-Path $root 'dist'
$tmp = Join-Path $root '.build\windows-setup'
$scratch = Join-Path $tmp ([Guid]::NewGuid().ToString('N'))
New-Item -Path $scratch -ItemType Directory | Out-Null
$version = (Select-String -LiteralPath "$root\Cargo.toml" -Pattern '^version = "(\d+\.\d+\.\d+)"' | Select-Object -First 1).Matches.Groups[1].Value
if (!$version) { throw 'Missing version' }
Set-Content -LiteralPath "$tmp\Version.cs" -Encoding ASCII -Value ('[assembly: System.Reflection.AssemblyVersion("' + $version + '.0")]')
$options = @('/nologo','/platform:x64','/optimize+','/codepage:65001','/utf8output',
    '/r:System.dll','/r:System.Core.dll','/r:System.Windows.Forms.dll','/r:System.Drawing.dll',
    '/r:System.Runtime.Serialization.dll','/r:Microsoft.CSharp.dll',
    "/win32icon:$root\ui\app.ico","/win32manifest:$PSScriptRoot\setup.manifest")
$code = @("$tmp\Version.cs","$PSScriptRoot\Engine.cs","$PSScriptRoot\Wizard.cs",
    "$PSScriptRoot\Registration.cs","$PSScriptRoot\UserData.cs")
$setup = "$tmp\ReefSSH-Windows-x64-Setup.exe"
& $compiler @options /target:winexe /define:UNINSTALLER "/out:$tmp\Uninstall.exe" @code
if ($LASTEXITCODE) { throw 'Uninstaller compilation failed.' }
$files = @('ReefSSH.exe','LICENSE','THIRD-PARTY-NOTICES.txt')
if ($WithLoader) { $files += 'WebView2Loader.dll' }
$resources = @("/resource:$tmp\Uninstall.exe,Uninstall.exe")
foreach ($file in $files) { $resources += "/resource:$dist\$file,$file" }
& $compiler @options /target:winexe "/out:$setup" @resources @code
if ($LASTEXITCODE) { throw 'Installer compilation failed.' }
$testDefines = if ($WithLoader) { '/define:SELFTEST,WITH_LOADER' } else { '/define:SELFTEST' }
& $compiler @options /target:exe $testDefines /main:ReefSetup.Verify "/out:$tmp\Verify.exe" @resources @code "$PSScriptRoot\Verify.cs"
if ($LASTEXITCODE) { throw 'Installer verification program compilation failed.' }
& "$tmp\Verify.exe" $setup $dist $scratch
if ($LASTEXITCODE) { throw 'Installation payload or self-test failed.' }
[System.IO.Directory]::Delete($scratch, $false)
Copy-Item -LiteralPath $setup -Destination $dist -Force
Write-Output "Verified $dist\ReefSSH-Windows-x64-Setup.exe"
