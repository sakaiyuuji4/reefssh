#Requires -Version 7.0
using namespace System.IO
using namespace System.Reflection.Metadata
using namespace System.Reflection.PortableExecutable

[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Installer,
    [Parameter(Mandatory)][string]$Output
)

$ErrorActionPreference = 'Stop'
$source = (Resolve-Path -LiteralPath $Installer).ProviderPath
$destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)

# Treat the previous release as data. PEReader inspects the CLR manifest
# directly without loading the installer assembly or running its code.
$stream = [File]::OpenRead($source)
$image = $client = $reader = $null
try {
    if ($stream.Length -lt 64 -or $stream.Length -gt 512MB) { throw 'Invalid installer size.' }
    $image = [PEReader]::new($stream, [PEStreamOptions]::LeaveOpen)
    $headers = $image.PEHeaders
    if (!$image.HasMetadata -or $headers.CoffHeader.Machine -ne [Machine]::Amd64) {
        throw 'Expected a managed Windows x64 installer.'
    }
    $metadata = [PEReaderExtensions]::GetMetadataReader($image)
    if (!$metadata.IsAssembly -or $metadata.ManifestResources.Count -gt 1024) {
        throw 'Invalid installer manifest.'
    }
    $offset = $null
    foreach ($handle in $metadata.ManifestResources) {
        $resource = $metadata.GetManifestResource($handle)
        if (![StringComparer]::Ordinal.Equals($metadata.GetString($resource.Name), 'ReefSSH.exe')) { continue }
        if ($null -ne $offset -or !$resource.Implementation.IsNil) {
            throw 'Duplicate or external ReefSSH.exe resource.'
        }
        $offset = $resource.Offset
    }
    if ($null -eq $offset) { throw 'Missing embedded ReefSSH.exe.' }

    # Resource offsets are relative to the CLR resource directory. The
    # four-byte little-endian length prefix is not part of the client.
    $directory = $headers.CorHeader.ResourcesDirectory
    [int]$start = 0
    $index = $headers.GetContainingSectionIndex($directory.RelativeVirtualAddress)
    if ($index -lt 0 -or !$headers.TryGetDirectoryOffset($directory, [ref]$start)) {
        throw 'Invalid CLR resource directory.'
    }
    $section = $headers.SectionHeaders[$index]
    $end = [long]$start + $directory.Size
    if ($start -lt 0 -or $end -gt $stream.Length -or
        $end -gt [long]$section.PointerToRawData + $section.SizeOfRawData -or
        $offset -lt 0 -or $offset + 4 -gt $directory.Size) {
        throw 'Resource outside the installer section.'
    }
    $stream.Position = $start + $offset
    $reader = [BinaryReader]::new($stream, [Text.Encoding]::UTF8, $true)
    $size = $reader.ReadInt32()
    $payload = $stream.Position
    if ($size -lt 64 -or $size -gt 256MB -or $payload + $size -gt $end) {
        throw 'Invalid ReefSSH.exe resource size.'
    }
    $client = [PEReader]::new($stream, [PEStreamOptions]::LeaveOpen, $size)
    $exe = $client.PEHeaders
    if ($client.HasMetadata -or $exe.CoffHeader.Machine -ne [Machine]::Amd64 -or
        $exe.PEHeader.Magic -ne [PEMagic]::PE32Plus -or !$exe.IsExe -or
        $exe.GetContainingSectionIndex($exe.PEHeader.AddressOfEntryPoint) -lt 0) {
        throw 'Expected a native Windows x64 client.'
    }
    foreach ($part in $exe.SectionHeaders) {
        if ($part.PointerToRawData -lt 0 -or $part.SizeOfRawData -lt 0 -or
            [long]$part.PointerToRawData + $part.SizeOfRawData -gt $size) {
            throw 'Invalid client section bounds.'
        }
    }

    $stream.Position = $payload
    $target = [File]::Open($destination, [FileMode]::CreateNew, [FileAccess]::Write, [FileShare]::None)
    try {
        $buffer = [byte[]]::new(1MB)
        while ($size -gt 0) {
            $count = $stream.Read($buffer, 0, [Math]::Min($size, $buffer.Length))
            if (!$count) { throw 'Truncated client resource.' }
            $target.Write($buffer, 0, $count)
            $size -= $count
        }
    } finally {
        $target.Dispose()
    }
} finally {
    if ($client) { $client.Dispose() }
    if ($reader) { $reader.Dispose() }
    if ($image) { $image.Dispose() }
    $stream.Dispose()
}
