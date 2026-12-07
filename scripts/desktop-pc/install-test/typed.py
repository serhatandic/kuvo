"""Runs a command in a terminal of its own and types answers as they're asked for.

    typed.py <what to wait for>=<what to type>… -- <command> [arguments…]

Prints all the terminal showed, and ends as the command did."""
import os, pty, select, sys, time

split = sys.argv.index("--")
answers = [word.split("=", 1) for word in sys.argv[1:split]]
child, terminal = pty.fork()
if child == 0:
    os.execvp(sys.argv[split + 1], sys.argv[split + 1 :])
shown, seen, until = b"", 0, time.monotonic() + 300
while time.monotonic() < until:
    if select.select([terminal], [], [], 1)[0]:
        try:
            more = os.read(terminal, 65536)
        except OSError:
            break
        if not more:
            break
        shown += more
        if answers and (at := shown.find(answers[0][0].encode(), seen)) >= 0:
            seen = at + len(answers[0][0])
            os.write(terminal, answers.pop(0)[1].encode() + b"\n")
sys.stdout.buffer.write(shown.replace(b"\r\n", b"\n"))
sys.exit(os.waitstatus_to_exitcode(os.waitpid(child, 0)[1]) if time.monotonic() < until else 124)
