# Creates, formats, attaches and removes a disposable VHDX image for the
# raw-disk test on Windows. GitHub-hosted Windows runners run as administrator
# with UAC off, so this script runs with the runner's admin rights.
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [ValidateSet('prepare', 'remount', 'unmount', 'cleanup')]
    [string]$Command,

    [Parameter(Mandatory = $true)]
    [ValidateSet('ntfs', 'fat32', 'exfat')]
    [string]$Fs,

    [Parameter(Mandatory = $true)]
    [string]$Image,

    [Parameter(Mandatory = $true)]
    [string]$Mount
)

$ErrorActionPreference = 'Stop'

function Fail([string]$Message) {
    Write-Error "raw-disk: $Message" -ErrorAction Continue
    exit 1
}

$principal = New-Object Security.Principal.WindowsPrincipal([Security.Principal.WindowsIdentity]::GetCurrent())
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    Fail "script requires administrator rights (GitHub-hosted Windows runners provide them with UAC off)"
}

if (-not [System.IO.Path]::IsPathRooted($Image)) {
    Fail "image path must be absolute: $Image"
}
$Image = [System.IO.Path]::GetFullPath($Image)
if ([System.IO.Path]::GetFileName($Image) -notmatch '^raw-disk.*\.vhdx$') {
    Fail "image name must match raw-disk*.vhdx: $Image"
}
if ($Image -match '(?i)^[a-z]:\\$' -or $Image.StartsWith('\\')) {
    Fail "refusing image path: $Image"
}

$mountTrimmed = $Mount.TrimEnd('\', '/')
if ($mountTrimmed -notmatch '^[M-Zm-z]:$') {
    Fail "mount must be a free drive letter M-Z (for example D: is refused): $Mount"
}
$letter = $mountTrimmed.Substring(0, 1).ToUpperInvariant()
$systemDrive = $env:SystemDrive.TrimEnd('\').ToUpperInvariant()
if ("${letter}:" -eq $systemDrive) {
    Fail "refusing to use the system drive as mount: $Mount"
}
$mountRoot = "${letter}:\"
$fileSystem = switch ($Fs) {
    'ntfs' { 'NTFS' }
    'fat32' { 'FAT32' }
    'exfat' { 'exFAT' }
}

function Test-DriveLetterInUse([string]$DriveLetter) {
    return [bool](Get-PSDrive -Name $DriveLetter -ErrorAction SilentlyContinue)
}

function Get-OurDiskImage {
    try {
        return Get-DiskImage -ImagePath $Image -ErrorAction Stop
    } catch {
        return $null
    }
}

function Assert-OurDisk([int]$DiskNumber) {
    $disk = Get-Disk -Number $DiskNumber -ErrorAction Stop
    if ($disk.IsSystem -or $disk.IsBoot) {
        Fail "refusing to touch system or boot disk $DiskNumber"
    }
    if ($disk.Size -gt 256MB) {
        Fail "refusing to touch disk $DiskNumber of unexpected size $($disk.Size)"
    }
    return $disk
}

function Get-OurAttachedDisk {
    $diskImage = Get-OurDiskImage
    if (-not $diskImage -or -not $diskImage.Attached) {
        Fail "VHDX is not attached: $Image"
    }
    $disk = $diskImage | Get-Disk -ErrorAction Stop
    return Assert-OurDisk ([int]$disk.Number)
}

function Get-OurPartition([int]$DiskNumber) {
    $partition = Get-Partition -DiskNumber $DiskNumber -ErrorAction Stop |
        Where-Object { $_.Type -ne 'Reserved' } |
        Select-Object -First 1
    if (-not $partition) {
        Fail "VHDX disk $DiskNumber has no data partition"
    }
    return $partition
}

function Ensure-PartitionLetter([int]$DiskNumber, [string]$DesiredLetter) {
    $dataPartition = Get-OurPartition $DiskNumber
    $partition = Get-Partition -DiskNumber $DiskNumber -PartitionNumber ($dataPartition.PartitionNumber)
    if ($partition.DriveLetter -eq 0) {
        Add-PartitionAccessPath -DiskNumber $DiskNumber -PartitionNumber $partition.PartitionNumber -AssignDriveLetter -ErrorAction Stop
        Start-Sleep -Milliseconds 1000
        $partition = Get-Partition -DiskNumber $DiskNumber -PartitionNumber ($partition.PartitionNumber)
    }
    $current = $partition.DriveLetter
    if ($current -eq 0) {
        Fail "partition on VHDX disk $DiskNumber has no drive letter"
    }
    if ([string]$current -ne $DesiredLetter) {
        $other = [char][string]$current
        if (Test-DriveLetterInUse $DesiredLetter) {
            Fail "wanted drive letter $DesiredLetter but it is in use"
        }
        Set-Partition -DriveLetter $other -NewDriveLetter ([char]$DesiredLetter) -ErrorAction Stop
        Start-Sleep -Milliseconds 1000
        $partition = Get-Partition -DiskNumber $DiskNumber -PartitionNumber ($partition.PartitionNumber)
    }
    if ([string]$partition.DriveLetter -ne $DesiredLetter) {
        Fail "could not assign drive letter $DesiredLetter to VHDX disk $DiskNumber"
    }
}

function Prepare {
    if ((Test-Path -LiteralPath $Image) -or (Get-Item -LiteralPath $Image -Force -ErrorAction SilentlyContinue)) {
        Fail "refusing to format existing path: $Image"
    }
    if (Test-DriveLetterInUse $letter) {
        Fail "refusing to use drive letter ${letter}: already in use"
    }
    $parent = Split-Path -Parent $Image
    if (-not (Test-Path -LiteralPath $parent -PathType Container)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }

    $diskpartScript = Join-Path $env:TEMP ("raw-disk-diskpart-{0}.txt" -f $PID)
    try {
        Set-Content -LiteralPath $diskpartScript -Encoding ASCII -Value "create vdisk file=`"$Image`" maximum=128 type=expandable"
        $output = & diskpart /s $diskpartScript 2>&1
        if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $Image -PathType Leaf)) {
            Fail "diskpart could not create VHDX: $($output -join ' ')"
        }
    } finally {
        Remove-Item -LiteralPath $diskpartScript -Force -ErrorAction SilentlyContinue
    }

    try {
        Mount-DiskImage -ImagePath $Image -ErrorAction Stop | Out-Null
        $disk = Get-OurAttachedDisk
        if (Get-Partition -DiskNumber $disk.Number -ErrorAction SilentlyContinue) {
            Fail "new VHDX disk $($disk.Number) unexpectedly already has partitions"
        }
        if (Test-DriveLetterInUse $letter) {
            Fail "refusing to use drive letter ${letter}: already in use"
        }
        Initialize-Disk -Number $disk.Number -PartitionStyle MBR -ErrorAction Stop | Out-Null
        $null = New-Partition -DiskNumber $disk.Number -UseMaximumSize -DriveLetter ([char]$letter) -ErrorAction Stop
        Format-Volume -DriveLetter ([char]$letter) -FileSystem $fileSystem -NewFileSystemLabel 'KnockKnockRaw' -Confirm:$false -Force -ErrorAction Stop | Out-Null
        Start-Sleep -Milliseconds 1000
        if (-not (Test-Path -LiteralPath $mountRoot -PathType Container)) {
            Fail "formatted VHDX is not mounted at $mountRoot"
        }
        $volume = Get-Volume -DriveLetter ([char]$letter) -ErrorAction Stop
        if ($volume.FileSystem -ne $fileSystem) {
            Fail "volume at $mountRoot is $($volume.FileSystem), expected $fileSystem"
        }
    } catch {
        try {
            $diskImage = Get-OurDiskImage
            if ($diskImage -and $diskImage.Attached) {
                Dismount-DiskImage -ImagePath $Image -ErrorAction SilentlyContinue | Out-Null
            }
        } catch {}
        if (Test-Path -LiteralPath $Image -PathType Leaf) {
            Remove-Item -LiteralPath $Image -Force -ErrorAction SilentlyContinue
        }
        Fail "prepare failed: $_"
    }
    Write-Output "RAW_MOUNT=$mountRoot"
}

function Remount {
    if (-not (Test-Path -LiteralPath $Image -PathType Leaf)) {
        Fail "image is not a regular file: $Image"
    }
    if (Test-DriveLetterInUse $letter) {
        Fail "refusing to use drive letter ${letter}: already in use"
    }
    try {
        Mount-DiskImage -ImagePath $Image -ErrorAction Stop | Out-Null
        $disk = Get-OurAttachedDisk
        Ensure-PartitionLetter $disk.Number $letter
        Start-Sleep -Milliseconds 1000
        if (-not (Test-Path -LiteralPath $mountRoot -PathType Container)) {
            Fail "VHDX is not mounted at $mountRoot"
        }
    } catch {
        try {
            $diskImage = Get-OurDiskImage
            if ($diskImage -and $diskImage.Attached) {
                Dismount-DiskImage -ImagePath $Image -ErrorAction SilentlyContinue | Out-Null
            }
        } catch {}
        Fail "remount failed: $_"
    }
    Write-Output "RAW_MOUNT=$mountRoot"
}

function Unmount {
    $diskImage = Get-OurDiskImage
    if ($diskImage -and $diskImage.Attached) {
        Dismount-DiskImage -ImagePath $Image -ErrorAction Stop | Out-Null
    }
}

function Cleanup {
    try {
        Unmount
    } catch {
        Write-Warning "raw-disk: unmount failed during cleanup: $_"
    }
    if (Test-Path -LiteralPath $Image -PathType Leaf) {
        Remove-Item -LiteralPath $Image -Force -ErrorAction Stop
    }
}

switch ($Command) {
    'prepare' { Prepare }
    'remount' { Remount }
    'unmount' { Unmount }
    'cleanup' { Cleanup }
}
