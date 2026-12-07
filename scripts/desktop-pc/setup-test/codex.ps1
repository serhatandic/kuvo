# A stand-in Codex for the setup test: it answers every turn with "Done.", and notes that it heard one.
$ErrorActionPreference = 'Stop'
if ($env:STAND_IN_ASKED -eq '--version') { [Console]::Out.Write("codex-cli 0.1.0`n"); exit 0 }
if ($env:STAND_IN_ASKED -ne 'app-server') { exit 2 }
$plain = [Text.UTF8Encoding]::new($false)
$heard = [IO.StreamReader]::new([Console]::OpenStandardInput(), $plain)
$said = [IO.StreamWriter]::new([Console]::OpenStandardOutput(), $plain); $said.AutoFlush = $true; $said.NewLine = "`n"
function Say($message) { $said.WriteLine(($message | ConvertTo-Json -Compress -Depth 12)) }
$turns = 0
while ($null -ne ($line = $heard.ReadLine())) {
    if (!$line.Trim()) { continue }
    $asked = $line | ConvertFrom-Json
    if ($null -eq $asked.method -or $null -eq $asked.id) { continue }
    switch ($asked.method) {
        'thread/start' { Say @{ id = $asked.id; result = @{ thread = @{ id = [guid]::NewGuid().ToString() } } } }
        'thread/resume' { Say @{ id = $asked.id; result = @{ thread = @{ id = $asked.params.threadId } } } }
        'model/list' { Say @{ id = $asked.id; result = @{ data = @(@{ id = 'gpt-test'; model = 'gpt-test'; displayName = 'GPT Test'; isDefault = $true; hidden = $false; supportedReasoningEfforts = @() }); nextCursor = $null } } }
        # (Nothing left running: without a list, the conversation would go on being called at work.)
        'thread/backgroundTerminals/list' { Say @{ id = $asked.id; result = @{ data = @(); nextCursor = $null } } }
        'turn/start' {
            $turns++
            $turn = "turn-$turns-$PID"; $thread = $asked.params.threadId
            [IO.File]::AppendAllText("$env:USERPROFILE\work\heard.log", "$turn`n")
            Say @{ id = $asked.id; result = @{ turn = @{ id = $turn; status = 'inProgress' } } }
            Say @{ method = 'turn/started'; params = @{ threadId = $thread; turn = @{ id = $turn } } }
            Say @{ method = 'item/completed'; params = @{ threadId = $thread; turnId = $turn; item = @{ type = 'agentMessage'; id = "said-$turn"; text = 'Done.' } } }
            Say @{ method = 'turn/completed'; params = @{ threadId = $thread; turn = @{ id = $turn; status = 'completed' } } }
        }
        default { Say @{ id = $asked.id; result = @{} } }
    }
}
