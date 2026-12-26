# try.py <installed program> <file>...: checks that all files are there, then lets HDM start and speaks to it as a browser would.
import json, os, re, struct, subprocess, sys, threading

program, *files = sys.argv[1:]
missing = [f for f in [program, *files] if not os.path.exists(f)]
assert not missing, f"missing: {missing}"
version = re.search(r'^version = "(.*)"', open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../Cargo.toml")).read(), re.M)[1]
# HDM's own edition of the extension, and the one in the Chrome Web Store
for browser_id in "gkgniefgipdjpaodpgjdinljmfolnikg", "pegjocdijepcfafmfhkimdcbgmmogefh":
    hdm = subprocess.Popen([program, f"chrome-extension://{browser_id}/"], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    for message in {"t": "start"}, {"t": "hello", "browser": "Chrome", "version": version, "youtube": False}:
        text = json.dumps(message, separators=(",", ":")).encode()
        hdm.stdin.write(struct.pack("<I", len(text)) + text)
        hdm.stdin.flush()
    answers = []

    def read():
        head = hdm.stdout.read(4)
        if len(head) == 4:
            answers.append(json.loads(hdm.stdout.read(struct.unpack("<I", head)[0])))

    reader = threading.Thread(target=read, daemon=True)
    reader.start()
    reader.join(60)
    hdm.kill()
    assert answers and answers[0]["t"] == "settings", f"no answer from HDM: {answers}"
    print("HDM started and answered the extension", browser_id)
