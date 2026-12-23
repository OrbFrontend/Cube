# Installs the latest Cube release on Windows, for this user only:
#   powershell -c "irm https://raw.githubusercontent.com/OrbFrontend/Cube/main/install.ps1 | iex"
# Run it again to update or repair. Archive names and layout come from
# .github/workflows/release.yml. Has to work in Windows PowerShell 5.1.

# A block of its own, so nothing set here stays in the user's session. It
# throws and never calls exit, which would close their window.
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'  # 5.1 downloads very slowly while it draws progress
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $repo = 'https://github.com/OrbFrontend/Cube'
    $app = Join-Path $env:LOCALAPPDATA 'Programs\Cube'

    # The machine's own processor: an emulated PowerShell is told another one.
    $machine = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
    $arch = switch ((Get-ItemProperty $machine).PROCESSOR_ARCHITECTURE) {
        'AMD64' { 'x86_64' }
        'ARM64' { 'arm64' }
        default { throw "Cube wasn't installed: there is no build for $_ processors." }
    }

    $tmp = Join-Path ([IO.Path]::GetTempPath()) ('cube-install-' + [Guid]::NewGuid())
    New-Item -ItemType Directory $tmp | Out-Null
    try {
        $tag = (Invoke-RestMethod "https://api.github.com/repos/OrbFrontend/Cube/releases/latest" -UseBasicParsing).tag_name
        if ($tag -notmatch '^v\d') { throw "Cube wasn't installed: couldn't find the latest release." }
        $name = "cube-$tag-windows-$arch"
        $zip = Join-Path $tmp "$name.zip"
        $sums = Join-Path $tmp 'SHA256SUMS'

        Write-Host "Downloading Cube $tag for windows-$arch..."
        try {
            Invoke-WebRequest "$repo/releases/download/$tag/SHA256SUMS" -OutFile $sums -UseBasicParsing
            Invoke-WebRequest "$repo/releases/download/$tag/$name.zip" -OutFile $zip -UseBasicParsing
        } catch {
            throw "Cube wasn't installed: couldn't download $tag. If it was just released, try again in a few minutes. ($_)"
        }
        $want = Get-Content $sums | ForEach-Object {
            $hash, $file = $_ -split '\s+\*?', 2
            if ($file -eq "$name.zip") { $hash }
        }
        if (-not $want) { throw "Cube wasn't installed: the release has no checksum for $name.zip." }
        # Not Get-FileHash or Expand-Archive: in 5.1 they are scripts, which
        # Windows' default execution policy can block.
        $sha = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead($zip)
        try { $got = [BitConverter]::ToString($sha.ComputeHash($stream)) -replace '-' } finally { $stream.Close() }
        if ($got -ne $want) {
            throw "Cube wasn't installed: the download doesn't match its checksum. Try again."
        }
        & "$env:SystemRoot\System32\tar.exe" -xf $zip -C $tmp
        if ($LASTEXITCODE -ne 0) { throw "Cube wasn't installed: couldn't unpack $name.zip." }
        $new = Join-Path $tmp $name
        & (Join-Path $new 'cube.exe') --version | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Cube wasn't installed: this build doesn't run on your system." }

        New-Item -ItemType Directory $app -Force | Out-Null
        foreach ($file in 'onnxruntime.dll', 'cube.exe') {
            $target = Join-Path $app $file
            # A file in use can't be overwritten but can be renamed. Cube
            # removes NAME.old and NAME.NUMBER.old later (update.rs, tidy).
            if (Test-Path $target) { Move-Item $target "$target.$PID.old" -Force }
            try {
                Copy-Item (Join-Path $new $file) $target
            } catch {
                if (Test-Path "$target.$PID.old") { Move-Item "$target.$PID.old" $target -Force }
                throw
            }
        }
    } finally {
        Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    }

    # Through the registry, to keep entries such as %USERPROFILE%\bin as they are.
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    try {
        $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
        if (($path -split ';') -notcontains $app) {
            $key.SetValue('Path', (@($path.TrimEnd(';'), $app) -ne '' -join ';'), 'ExpandString')
            # Setting any variable this way tells Windows that they changed.
            [Environment]::SetEnvironmentVariable('CUBE_INSTALL', '1', 'User')
            [Environment]::SetEnvironmentVariable('CUBE_INSTALL', $null, 'User')
        }
    } finally {
        $key.Close()
    }

    # The icon comes from cube.exe. Cube works without the shortcut, so a
    # failure here doesn't stop the install.
    $exe = Join-Path $app 'cube.exe'
    $menu = [Environment]::GetFolderPath('Programs')
    $link = Join-Path $menu 'Cube.lnk'
    try {
        # Not WScript.Shell, which garbles letters outside the system's code
        # page. This one only edits a shortcut, so it starts from an empty file.
        [IO.File]::WriteAllBytes($link, [byte[]]@())
        $shortcut = (New-Object -ComObject Shell.Application).NameSpace($menu).ParseName('Cube.lnk').GetLink
        $shortcut.Path = $exe
        $shortcut.WorkingDirectory = $env:USERPROFILE
        $shortcut.Description = 'Cube'
        $shortcut.Save()
        $inMenu = $true
    } catch {
        $inMenu = $false
        Remove-Item $link -ErrorAction SilentlyContinue
    }

    Write-Host "Installed Cube $tag in $app."
    if ($inMenu) {
        Write-Host 'To start, open Cube from the Start menu.'
    } else {
        Write-Host "Couldn't add Cube to the Start menu."
    }
    if (($env:Path -split ';') -contains $app) {
        Write-Host 'From a terminal, run: cube setup'
    } else {
        # A window reads PATH only when it opens, and a child process such as
        # powershell -c can't change it there. This line reaches the window
        # only if the script runs in the user's own PowerShell session.
        $env:Path = "$($env:Path.TrimEnd(';'));$app"
        # Has to work in both cmd and PowerShell, which quote paths differently.
        $here = $exe
        if ($here -match '\s') { $here = "cmd /c `"$here`"" }
        Write-Host 'From a new terminal window, run: cube setup'
        Write-Host "From this window, which can't find cube yet, run: $here setup"
    }
}
