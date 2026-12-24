$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    $scheduler = New-Object -ComObject 'Schedule.Service'
    $scheduler.Connect()
    $folder = $scheduler.GetFolder('\')
    $name = $env:KUVO_TASK_NAME
    $sid = $env:KUVO_TASK_SID
    $program = $env:KUVO_TASK_PROGRAM
    $arguments = $env:KUVO_TASK_ARGUMENTS
    $xml = $env:KUVO_TASK_XML
    function Resolve-Sid($name) {
        if ($name -match '^S-[0-9-]+$') { return $name }
        return [Security.Principal.NTAccount]::new($name).Translate([Security.Principal.SecurityIdentifier]).Value
    }
    $task = $null
    try {
        $task = $folder.GetTask($name)
    } catch {
        if ($_.Exception.GetBaseException().HResult -ne -2147024894) { throw }
    }
    if ($null -ne $task) {
        $current = $task.Definition
        $principal = Resolve-Sid $current.Principal.UserId
        if ($principal -ne $sid -or $current.Actions.Count -ne 1 -or
            $current.Actions.Item(1).Path -ne $program -or [string]$current.Actions.Item(1).Arguments -ne [string]$arguments) {
            throw 'A different program already uses this task name.'
        }
    }
    switch ($env:KUVO_TASK_ACTION) {
        'rescue-current' {
            # Return only the normalized operational fields of an owned job.
            if ($null -eq $task -or $current.Triggers.Count -ne 2 -or
                $current.Triggers.Item(1).Type -ne 9 -or
                $current.Triggers.Item(2).Type -ne 2) {
                [Console]::WriteLine('null')
                break
            }
            $logon = $current.Triggers.Item(1)
            $calendar = $current.Triggers.Item(2)
            $logonUser = ''
            if ($logon.UserId) { $logonUser = Resolve-Sid $logon.UserId }
            $facts = @{
                logonUser = $logonUser
                logonEnabled = [bool]$logon.Enabled
                calendarEnabled = [bool]$calendar.Enabled
                daysInterval = [int]$calendar.DaysInterval
                startBoundary = [string]$calendar.StartBoundary
                endBoundary = [string]$calendar.EndBoundary
                interval = [string]$calendar.Repetition.Interval
                duration = [string]$calendar.Repetition.Duration
                stopAtDurationEnd = [bool]$calendar.Repetition.StopAtDurationEnd
                enabled = [bool]$current.Settings.Enabled
                multipleInstances = [int]$current.Settings.MultipleInstances
                executionTimeLimit = [string]$current.Settings.ExecutionTimeLimit
                startWhenAvailable = [bool]$current.Settings.StartWhenAvailable
                disallowBattery = [bool]$current.Settings.DisallowStartIfOnBatteries
                stopOnBattery = [bool]$current.Settings.StopIfGoingOnBatteries
                runLevel = [int]$current.Principal.RunLevel
                logonType = [int]$current.Principal.LogonType
            }
            [Console]::WriteLine(($facts | ConvertTo-Json -Compress))
        }
        'register' {
            if ($xml) {
                $acl = "O:${sid}D:P(A;;GA;;;${sid})(A;;GA;;;SY)"
                [void]$folder.RegisterTask($name, $xml, 6, $sid, $null, 3, $acl)
                [Console]::WriteLine('registered')
                break
            }
            if ($null -ne $task) { break }
            $definition = $scheduler.NewTask(0)
            $definition.RegistrationInfo.Description = 'Starts Kuvo when you sign in.'
            $definition.Principal.UserId = $sid
            $definition.Principal.LogonType = 3 # TASK_LOGON_INTERACTIVE_TOKEN
            $definition.Principal.RunLevel = 0  # TASK_RUNLEVEL_LUA
            $settings = $definition.Settings
            $settings.Hidden = $true
            $settings.DisallowStartIfOnBatteries = $false
            $settings.StopIfGoingOnBatteries = $false
            $settings.ExecutionTimeLimit = 'PT0S'
            $settings.RestartInterval = 'PT1M'
            $settings.RestartCount = 999
            $settings.MultipleInstances = 2 # TASK_INSTANCES_IGNORE_NEW
            $definition.Triggers.Create(9).UserId = $sid # TASK_TRIGGER_LOGON
            # RestartOnFailure did not retry failed demand starts on Windows 11.
            # The repeating trigger also covers that case. IgnoreNew protects a live run.
            $retry = $definition.Triggers.Create(1) # TASK_TRIGGER_TIME
            $retry.StartBoundary = [DateTime]::UtcNow.AddMinutes(1).ToString('yyyy-MM-ddTHH:mm:ssZ')
            $retry.Repetition.Interval = 'PT1M'
            $action = $definition.Actions.Create(0) # TASK_ACTION_EXEC
            $action.Path = $program
            # Keep control with the installing SID, including when sshd gave it an elevated token.
            $acl = "O:${sid}D:P(A;;GA;;;${sid})(A;;GA;;;SY)"
            [void]$folder.RegisterTaskDefinition($name, $definition, 2, $sid, $null, 3, $acl)
            [Console]::WriteLine('registered')
        }
        'start' {
            if ($null -eq $task) { throw 'The Kuvo sign-in task is missing.' }
            try {
                # One that was turned off refuses to run.
                if (-not $task.Enabled) { $task.Enabled = $true }
                [void]$task.Run($null)
            } catch {
                switch ($_.Exception.HResult) {
                    -2147216608 { [Console]::WriteLine('sign-in') } # SCHED_E_USER_NOT_LOGGED_ON
                    -2147216609 { } # SCHED_E_ALREADY_RUNNING
                    default { throw }
                }
            }
        }
        'exists' {
            [Console]::WriteLine($(if ($null -ne $task) { 'present' } else { 'absent' }))
        }
        'remove' {
            if ($null -ne $task) {
                try {
                    $folder.DeleteTask($name, 0)
                } catch {
                    # Another removal can win between GetTask and DeleteTask.
                    if ($_.Exception.GetBaseException().HResult -ne -2147024894) { throw }
                }
            }
        }
        default { throw 'Unknown task operation.' }
    }
    # A handled missing-task HRESULT can leave PowerShell's implicit exit status at 1.
    exit 0
} catch {
    [Console]::WriteLine($_.Exception.GetBaseException().Message)
    exit 1
}
