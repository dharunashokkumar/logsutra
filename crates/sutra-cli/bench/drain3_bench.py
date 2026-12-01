"""Python drain3 on the lines `sutra bench` uses: drain3_bench.py <folder> <runs> <lines>.

Prints [{"engine", "dataset", "runs": [lines/s, ...]}] for drain3 as it comes, and with masking
rules like ours (our mask also checks word borders and recovers the values, which regexes alone
cannot). Single-threaded; every run starts with an empty tree.
"""

import csv
import itertools
import json
import platform
import sys
import time
from importlib.metadata import version
from pathlib import Path

from drain3 import TemplateMiner
from drain3.masking import MaskingInstruction
from drain3.template_miner_config import TemplateMinerConfig

SETS = ["Apache", "OpenSSH", "Hadoop", "Zookeeper"]
MASKS = [
    (r"\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?)?|\d{2}:\d{2}:\d{2}(?:[.,]\d+)?", "TS"),
    (r"(?:[0-9A-Fa-f]{1,4}:){2,7}[0-9A-Fa-f]{1,4}", "IP"),
    (r"\d{1,3}(?:\.\d{1,3}){3}(?::\d{1,5})?", "IP"),
    (r"[0-9A-Fa-f]{8}(?:-[0-9A-Fa-f]{4}){3}-[0-9A-Fa-f]{12}", "UUID"),
    (r"0[xX][0-9A-Fa-f]+|\b(?=[0-9A-Fa-f]*\d)(?=[0-9A-Fa-f]*[A-Fa-f])[0-9A-Fa-f]{8,}\b", "HEX"),
    (r"(?<![\w/.-])(?:/[\w.+@~%-]+)+/?", "PATH"),
    (r"(?<![A-Za-z0-9])[0-9]+(?:[._][0-9]+)*(?![A-Za-z0-9])", "NUM"),
]


def miner(masked):
    config = TemplateMinerConfig()
    config.drain_depth = 4
    config.drain_sim_th = 0.4
    config.drain_max_children = 100
    config.parametrize_numeric_tokens = True
    if masked:
        config.masking_instructions = [MaskingInstruction(p, name) for p, name in MASKS]
    return TemplateMiner(config=config)


def main():
    folder, runs, count = Path(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
    v = version("drain3")
    print(f"drain3 {v}, Python {platform.python_version()}", file=sys.stderr)
    out = []
    for name in SETS:
        path = folder / f"{name}_2k.log_structured.csv"
        with open(path, newline="", encoding="utf-8") as f:
            content = [row["Content"] for row in csv.DictReader(f)]
        for masked in (False, True):
            speeds = []
            for _ in range(runs):
                m = miner(masked)
                start = time.perf_counter()
                for line in itertools.islice(itertools.cycle(content), count):
                    m.add_log_message(line)
                speeds.append(count / (time.perf_counter() - start))
            engine = f"drain3 {v} ({'masking' if masked else 'no masking'})"
            out.append({"engine": engine, "dataset": name, "runs": speeds})
    print(json.dumps(out))


if __name__ == "__main__":
    main()
