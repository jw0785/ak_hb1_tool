Get-PnpDevice -FriendlyName "*HB1*" | ForEach-Object {
    $dev = $_
    $hw = (Get-PnpDeviceProperty -InputObject $dev -KeyName "DEVPKEY_Device_HardwareIds" -ErrorAction SilentlyContinue).Data
    $parent = (Get-PnpDeviceProperty -InputObject $dev -KeyName "DEVPKEY_Device_Parent" -ErrorAction SilentlyContinue).Data
    $targetString = "$($dev.InstanceId) $hw $parent"

    # Extract VID & PID
    $vid = if ($targetString -match 'VID[&_]([0-9A-Fa-f]+)') { "0x$($Matches[1])" } else { "N/A" }
    $productId = if ($targetString -match 'PID[&_]([0-9A-Fa-f]+)') { "0x$($Matches[1])" } else { "N/A" }

    # Extract MAC from Bluetooth property or instance hierarchy
    $macRaw = (Get-PnpDeviceProperty -InputObject $dev -KeyName "DEVPKEY_Bluetooth_DeviceAddress" -ErrorAction SilentlyContinue).Data
    if (-not $macRaw -and $targetString -match '(?i)(?:Dev_|&0&)([0-9A-Fa-f]{12})') {
        $macRaw = $Matches[1]
    }

    $mac = if ($macRaw) {
        (($macRaw -replace '[:-]', '') -replace '..(?!$)', '$&:').ToUpper()
    } else {
        "N/A"
    }

    if ($vid -ne "N/A" -or $mac -ne "N/A") {
        [PSCustomObject]@{
            Device = $dev.FriendlyName
            MAC    = $mac
            VID    = $vid
            PID    = $productId
            Status = $dev.Status
        }
    }
} | Format-Table -AutoSize