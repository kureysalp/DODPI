<#
.SYNOPSIS
Tests everything about the DODPI service that needs administrator rights.

.DESCRIPTION
Installs the service from a build directory, checks it, and removes it again.
Refuses to run when DODPI is already installed, because it uninstalls at the
end. Takes about a minute. Exit code 0 means every check passed.

.EXAMPLE
.\elevated-smoke.ps1 -BuildDir C:\src\DODPI\target\release -LogPath C:\temp\smoke.log
#>
#Requires -RunAsAdministrator
param(
    [Parameter(Mandatory)] [string] $BuildDir,
    [Parameter(Mandatory)] [string] $LogPath
)

$ErrorActionPreference = 'Stop'
$ServiceName = 'DODPI'
$RelayIp = '127.77.0.1'
$InstallDir = Join-Path $env:ProgramFiles 'DODPI'
$InstalledExe = Join-Path $InstallDir 'dodpi-service.exe'
$BuiltExe = Join-Path (Resolve-Path $BuildDir) 'dodpi-service.exe'
$TaskName = "dodpi-smoke-$PID"
$RulePrefix = '{6D0C6A5E-3F7B-4B52-9E1D-D0D9100000'
$RuleTables = @(
    'HKLM:\SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig'
    'HKLM:\SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig'
)
$script:Passed = 0
$script:Failed = 0

# Never throws: a log that is locked or cannot grow must not prevent clean up.
function Write-Log([string] $Text) {
    foreach ($attempt in 1..5) {
        try {
            Add-Content -LiteralPath $LogPath -Value $Text -Encoding utf8
            break
        } catch { Start-Sleep -Milliseconds 100 }
    }
    Write-Host $Text
}

# Runs a check: passes when the block returns $true. An error is a failure, and
# the next check still runs.
function Test-That([string] $Name, [scriptblock] $Check) {
    try {
        $result = @(& $Check)
        $ok = $result.Count -gt 0 -and $result[-1] -eq $true
        $detail = if ($ok) { '' } else { " -- got: $result" }
    } catch {
        $ok = $false
        $detail = " -- $_"
    }
    if ($ok) { $script:Passed++ } else { $script:Failed++ }
    Write-Log ('{0}  {1}{2}' -f $(if ($ok) { 'PASS' } else { 'FAIL' }), $Name, $detail)
}

# Runs dodpi-service and returns its exit code; what it prints goes to the log.
function Invoke-Dodpi([string] $Exe, [string[]] $Arguments) {
    $old = $ErrorActionPreference
    $ErrorActionPreference = 'Continue' # text on stderr is not an exception
    try {
        & $Exe @Arguments 2>&1 | ForEach-Object { Write-Log "      > $_" }
        return $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $old
    }
}

# The same as the signed-in user without administrator rights.
function Invoke-Unelevated([string] $Exe, [string] $Arguments) {
    $user = [Security.Principal.WindowsIdentity]::GetCurrent().Name
    $task = @{
        TaskName  = $TaskName
        Action    = New-ScheduledTaskAction -Execute $Exe -Argument $Arguments
        Principal = New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
        Settings  = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries
    }
    Register-ScheduledTask @task -Force | Out-Null
    try {
        Start-ScheduledTask -TaskName $TaskName
        $pending = 267009, 267011, 267045 # running, has not run yet, queued
        foreach ($i in 1..80) {
            Start-Sleep -Milliseconds 500
            $code = (Get-ScheduledTaskInfo -TaskName $TaskName).LastTaskResult
            if ($code -notin $pending) { return $code }
        }
        throw 'the unelevated task did not finish'
    } finally {
        Unregister-ScheduledTask -TaskName $TaskName -Confirm:$false
    }
}

function Get-Addresses([string] $Name) {
    @(Resolve-DnsName $Name -Type A -DnsOnly -ErrorAction SilentlyContinue |
        Where-Object { $_.Type -eq 'A' } | ForEach-Object { $_.IPAddress } | Sort-Object)
}

function Get-OurRules {
    foreach ($table in $RuleTables) {
        if (Test-Path -LiteralPath $table) {
            Get-ChildItem -LiteralPath $table | Where-Object { $_.PSChildName -like "$RulePrefix*" }
        }
    }
}

function Write-ServiceLog {
    Write-Log '      service log:'
    Get-Content -Path (Join-Path $InstallDir 'logs\*.log') -ErrorAction SilentlyContinue |
        ForEach-Object { Write-Log "      > $_" }
}

function Get-DodpiService {
    Get-CimInstance Win32_Service -Filter "Name='$ServiceName'"
}

# Polls until the block returns true; logs how long it took.
function Wait-Until([string] $What, [int] $Seconds, [scriptblock] $Condition) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Condition) {
            Write-Log ('      {0} after {1} ms' -f $What, $watch.ElapsedMilliseconds)
            return $true
        }
        Start-Sleep -Milliseconds 100
    } while ($watch.Elapsed.TotalSeconds -lt $Seconds)
    return $false
}

function Test-DiscordGoesToRelay {
    Test-That 'discord.com resolves to the relay' {
        Wait-Until 'relay address seen' 10 { "$(Get-Addresses 'discord.com')" -eq $RelayIp }
    }
}

function Test-NothingLeft {
    Test-That 'service is gone' { Wait-Until 'gone' 5 { $null -eq (Get-DodpiService) } }
    Test-That 'install folder is gone' { -not (Test-Path -LiteralPath $InstallDir) }
    Test-That 'DNS rules are gone' { @(Get-OurRules).Count -eq 0 }
}

# File system or service rights that would let a normal user take over.
function Get-UnsafeWriters([string] $Path) {
    $trusted = @(
        'S-1-5-18'     # SYSTEM
        'S-1-5-32-544' # Administrators
        'S-1-3-0'      # Creator owner, a template
        'S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464' # TrustedInstaller
    )
    $write = [Security.AccessControl.FileSystemRights] 'WriteData, AppendData, WriteAttributes, WriteExtendedAttributes, Delete, DeleteSubdirectoriesAndFiles, ChangePermissions, TakeOwnership'
    $genericWrite = 0x50000000 # GENERIC_ALL, GENERIC_WRITE
    (Get-Acl -LiteralPath $Path).GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]) |
        Where-Object {
            $_.AccessControlType -eq 'Allow' -and $_.IdentityReference.Value -notin $trusted -and
            ([int64] $_.FileSystemRights -band ([int64] $write -bor $genericWrite))
        }
}

Set-Content -LiteralPath $LogPath -Value "DODPI elevated smoke test, $(Get-Date -Format s)" -Encoding utf8
Write-Log "Windows $([Environment]::OSVersion.Version), build directory $BuildDir"
if ((Get-DodpiService) -or (Test-Path -LiteralPath $InstallDir)) {
    Write-Log 'FAIL  DODPI is already installed. Uninstall it first; this test would remove it.'
    exit 1
}

try {
    $discordBefore = Get-Addresses 'discord.com'
    $exampleBefore = Get-Addresses 'example.com'
    Write-Log "      before: discord.com = $discordBefore; example.com = $exampleBefore"

    Write-Log '-- install and start'
    Test-That 'install --start succeeds' { (Invoke-Dodpi $BuiltExe 'install', '--start') -eq 0 }
    Test-That 'service runs' { (Get-DodpiService).State -eq 'Running' }
    Test-That 'fresh install starts on demand' { (Get-DodpiService).StartMode -eq 'Manual' }
    Test-That 'service runs as LocalSystem' { (Get-DodpiService).StartName -eq 'LocalSystem' }
    Test-That 'image path is the quoted installed copy' {
        (Get-DodpiService).PathName -eq "`"$InstalledExe`" service"
    }
    Test-That 'restarts after a crash' { "$(sc.exe qfailure $ServiceName)" -match 'RESTART' }

    Write-Log '-- DNS policy'
    Test-That 'one rule, for Discord, to the relay' {
        $rules = @(Get-OurRules)
        $names = $rules[0].GetValue('Name')
        Write-Log "      $($rules[0].Name): $names"
        $rules.Count -eq 1 -and $rules[0].GetValue('GenericDNSServers') -eq $RelayIp -and
        $names -contains 'discord.com' -and $names -contains '.discord.com' -and
        -not ($names -notmatch '^\.?(discord|dis\.gd)')
    }
    Test-That 'Windows lists the rule' {
        @(Get-DnsClientNrptRule | Where-Object {
            $_.Namespace -contains '.discord.com' -and "$($_.NameServers)" -eq $RelayIp }).Count -eq 1
    }
    Test-That 'rule key is volatile' {
        # A volatile key refuses to get a permanent child. Any other error, or
        # no rule at all, is a failure.
        $rule = @(Get-OurRules)[0]
        if (-not $rule) { throw 'there is no rule' }
        try {
            $child = New-Item -Path "$($rule.PSPath)\x"
            Remove-Item -LiteralPath $child.PSPath
            $false
        } catch {
            if (($_.Exception.HResult -band 0xFFFF) -ne 1021) { throw } # ERROR_CHILD_MUST_BE_VOLATILE
            $true
        }
    }
    Test-DiscordGoesToRelay
    Test-That 'a subdomain resolves to the relay' { "$(Get-Addresses 'gateway.discord.gg')" -eq $RelayIp }
    Test-That 'programs get the same answer' {
        # All of them: a real IPv6 address would lead around the relay.
        "$([Net.Dns]::GetHostAddresses('discord.com'))" -eq $RelayIp
    }
    Test-That 'example.com does not' {
        $now = Get-Addresses 'example.com'
        $now.Count -gt 0 -and $now -notcontains $RelayIp
    }

    Write-Log '-- traffic'
    Test-That 'Discord answers through the relay' {
        $answer = "$(curl.exe -sS -m 20 -w ' %{http_code} %{remote_ip}' https://discord.com/api/v10/gateway)"
        Write-Log "      > $answer"
        $answer -match 'gateway\.discord\.gg.* 200 127\.77\.0\.1$'
    }
    Test-That 'example.com is reached directly' {
        $answer = "$(curl.exe -sS -m 20 -o NUL -w '%{http_code} %{remote_ip}' https://example.com/)"
        Write-Log "      > $answer"
        $answer -match '^200 ' -and $answer -notmatch [regex]::Escape($RelayIp)
    }

    Write-Log '-- rights'
    Test-That 'service grants users start and stop, no configuration' {
        $sddl = "$(sc.exe sdshow $ServiceName)".Trim()
        Write-Log "      $sddl"
        $forbidden = 0x2 -bor 0x10000 -bor 0x40000 -bor 0x80000 -bor 0x50000000
        $users = (New-Object Security.AccessControl.RawSecurityDescriptor $sddl).DiscretionaryAcl |
            Where-Object { $_.SecurityIdentifier.Value -notin 'S-1-5-18', 'S-1-5-32-544' }
        $interactive = $users | Where-Object { $_.SecurityIdentifier.Value -eq 'S-1-5-4' }
        -not ($users | Where-Object { $_.AccessMask -band $forbidden }) -and
        ($interactive.AccessMask -band 0x30) -eq 0x30
    }
    Test-That 'users cannot write to the installed files' {
        $paths = @($InstallDir) + (Get-ChildItem -LiteralPath $InstallDir -Recurse).FullName
        $unsafe = $paths | Where-Object { Get-UnsafeWriters $_ }
        if ($unsafe) { "$unsafe" } else { $true }
    }
    Test-That 'users cannot write to the DNS rule' {
        # -LiteralPath does not find registry keys in Windows PowerShell 5.1.
        $access = (Get-Acl -Path @(Get-OurRules)[0].PSPath).GetAccessRules(
            $true, $true, [Security.Principal.SecurityIdentifier])
        $unsafe = $access | Where-Object {
            $_.IdentityReference.Value -in 'S-1-5-4', 'S-1-5-11', 'S-1-5-32-545', 'S-1-1-0' -and
            $_.AccessControlType -eq 'Allow' -and ([int64] $_.RegistryRights -band 0x500D0006) }
        -not $unsafe
    }
    Test-That 'a normal user can stop it' {
        (Invoke-Unelevated $BuiltExe 'stop') -eq 0 -and (Get-DodpiService).State -eq 'Stopped'
    }
    Test-That 'a normal user can start it' {
        (Invoke-Unelevated $BuiltExe 'start') -eq 0 -and (Get-DodpiService).State -eq 'Running'
    }
    Test-That 'a normal user cannot change it' {
        (Invoke-Unelevated $BuiltExe 'autostart on') -eq 3 -and (Get-DodpiService).StartMode -eq 'Manual'
    }

    Write-Log '-- autostart and update'
    Test-That 'autostart on' {
        (Invoke-Dodpi $BuiltExe 'autostart', 'on') -eq 0 -and (Get-DodpiService).StartMode -eq 'Auto'
    }
    Test-That 'reinstalling keeps it running and keeps autostart' {
        $before = (Get-DodpiService).ProcessId
        $code = Invoke-Dodpi $BuiltExe 'install'
        $service = Get-DodpiService
        $code -eq 0 -and $service.State -eq 'Running' -and $service.ProcessId -ne $before -and
        $service.StartMode -eq 'Auto'
    }
    Test-That 'autostart off' {
        (Invoke-Dodpi $BuiltExe 'autostart', 'off') -eq 0 -and (Get-DodpiService).StartMode -eq 'Manual'
    }

    Write-Log '-- crash'
    Test-That 'comes back after a crash' {
        $crashed = (Get-DodpiService).ProcessId
        taskkill.exe /F /PID $crashed | Out-Null
        Wait-Until 'running again' 15 {
            $service = Get-DodpiService
            $service.State -eq 'Running' -and $service.ProcessId -ne $crashed
        }
    }
    Test-DiscordGoesToRelay

    Write-Log '-- stop'
    Test-That 'stop succeeds' { (Invoke-Dodpi $InstalledExe 'stop') -eq 0 }
    Test-That 'DNS rules are gone' { @(Get-OurRules).Count -eq 0 }
    Test-That 'discord.com resolves as before' {
        Wait-Until 'previous address seen' 10 {
            $now = Get-Addresses 'discord.com'
            $now -notcontains $RelayIp -and ("$now" -eq "$discordBefore" -or
                ($now | Where-Object { $_ -in $discordBefore }))
        }
    }
    Test-That 'ports are free' {
        @(Get-NetTCPConnection -LocalAddress $RelayIp -State Listen -ErrorAction SilentlyContinue).Count -eq 0
    }
    Write-ServiceLog

    Write-Log '-- uninstall'
    Test-That 'uninstall succeeds' { (Invoke-Dodpi $BuiltExe 'uninstall') -eq 0 }
    Test-NothingLeft

    Write-Log '-- uninstall while running, from the installed copy'
    Test-That 'install --autostart on --start succeeds' {
        (Invoke-Dodpi $BuiltExe 'install', '--autostart', 'on', '--start') -eq 0 -and
        (Get-DodpiService).StartMode -eq 'Auto'
    }
    Test-That 'uninstall succeeds' { (Invoke-Dodpi $InstalledExe 'uninstall') -eq 0 }
    Test-NothingLeft
    Test-That 'the running program was moved aside for deletion' {
        $trash = @(Get-ChildItem -Path "$InstallDir.*.delete")
        $trash | Remove-Item # it has ended by now; Windows would do it at the next start
        $trash.Count -eq 1
    }
} catch {
    $script:Failed++
    Write-Log "FAIL  test script error: $_ $($_.InvocationInfo.PositionMessage)"
} finally {
    Write-Log '-- clean up'
    try {
        if ((Get-DodpiService) -or (Test-Path -LiteralPath $InstallDir) -or @(Get-OurRules).Count) {
            Write-ServiceLog # the script ended early, so this may say why
            Write-Log "      uninstall: exit code $(Invoke-Dodpi $BuiltExe 'uninstall')"
        }
        Test-NothingLeft
    } catch {
        $script:Failed++
        Write-Log "FAIL  clean up: $_"
    }
    $result = if ($script:Failed) { 'FAIL' } else { 'PASS' }
    Write-Log "RESULT: $result, $($script:Passed) passed, $($script:Failed) failed"
}
exit [int] ($script:Failed -gt 0)
