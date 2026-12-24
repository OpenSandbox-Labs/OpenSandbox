"""Drive a private test page inside the sandbox and save visual evidence."""
from pathlib import Path
from opensandbox import Client

with Client().create("browser", memoryMB=512) as sandbox:
    sandbox.write("public/index.html", b"""<input id="name"><button
        onclick="document.body.textContent='Hello '+document.querySelector('#name').value"
        >Submit</button>""")
    sandbox.browser("start", width=1024, height=720)
    sandbox.browser("navigate", url="http://127.0.0.1:8000/")
    sandbox.browser("fill", selector="#name", text="OpenSandbox")
    sandbox.browser("click", selector="button")
    Path("browser-result.png").write_bytes(sandbox.screenshot())
