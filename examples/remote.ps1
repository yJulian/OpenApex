# Shows the processor load on the number row and on the display.
# Turn on "Allow other programs to control the keyboard" in the settings of OpenApex first.
# Stop with Ctrl+C; OpenApex then returns to your own lighting.

$pipe = [IO.Pipes.NamedPipeClientStream]::new('.', 'openapex', 'InOut')
$pipe.Connect(2000)
$writer = [IO.StreamWriter]::new($pipe)
$writer.AutoFlush = $true
$reader = [IO.StreamReader]::new($pipe)

try {
    while ($true) {
        $load = (Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average
        $keys = @{}
        foreach ($i in 0..9) {
            # 0x1E to 0x27 are the HID usage codes of the keys 1 to 0.
            $code = '0x{0:X2}' -f (0x1E + $i)
            $keys[$code] = if ($load -gt $i * 10) { '#FF4000' } else { '#001020' }
        }
        # One JSON object per line; every line gets one answer.
        $writer.WriteLine((@{ keys = $keys; text = "CPU $load %" } | ConvertTo-Json -Compress))
        $answer = $reader.ReadLine() | ConvertFrom-Json
        if (-not $answer.ok) { throw $answer.error }
        Start-Sleep -Milliseconds 500
    }
}
finally {
    $pipe.Dispose()
}
