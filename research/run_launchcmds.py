# Runner: start Ghidra headless via pyghidra, open the analyzed fc3 project,
# and run the launch-command decompile pass (research/ghidra_launchcmds.py).
#
# Usage: <ghidra venv python> research/run_launchcmds.py
#   venv: C:\Users\bsbla\AppData\Roaming\ghidra\ghidra_12.2_PUBLIC\venv\Scripts\python.exe

import sys
import os

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

GHIDRA_DIR = r"X:\Ghidra\ghidra_12.2_PUBLIC_20261016\ghidra_12.2_PUBLIC"
PROJECT_DIR = r"C:\vibedev\ghidra_fc3"
PROJECT_NAME = "fc3"
PROGRAM_PATH = "/FC3_d3d11.dll"

import pyghidra

pyghidra.start(install_dir=GHIDRA_DIR)

from pyghidra import open_project, consume_program

project = open_project(PROJECT_DIR, PROJECT_NAME)
prog, consumer = consume_program(project, PROGRAM_PATH)

try:
    mod = sys.argv[1] if len(sys.argv) > 1 else "ghidra_launchcmds"
    import importlib
    m = importlib.import_module(mod)
    m.run(prog)
finally:
    try:
        consumer.close()
    except Exception:
        pass