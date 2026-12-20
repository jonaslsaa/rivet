"""Extract the three furnace recipe types from Paper 26.2 after applyPatches."""

import argparse
from collections import Counter
import json
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[3]
PAPER = ROOT / "working/Paper"
PIN = "0a993450f129c4942c2a9ed45ba047412b4667cf"
RECIPES = PAPER / "paper-server/src/minecraft/resources/data/minecraft/recipe"
OUTPUT = ROOT / "crates/rivet-world/src/crafting/furnace_recipes.json"
COUNTS = {"minecraft:smelting": 73, "minecraft:blasting": 25, "minecraft:smoking": 9}


def extract() -> bytes:
    head = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=PAPER, text=True)
    if head.strip() != PIN:
        raise SystemExit(f"Expected Paper {PIN}, got {head.strip()}")
    recipes = {}
    for path in sorted(RECIPES.rglob("*.json")):
        value = json.loads(path.read_bytes())
        if value["type"] in COUNTS:
            name = path.relative_to(RECIPES).with_suffix("").as_posix()
            recipes[f"minecraft:{name}"] = value
    counts = Counter(recipe["type"] for recipe in recipes.values())
    if counts != COUNTS:
        raise SystemExit(f"Incomplete furnace recipe set {counts}, expected {COUNTS}")
    rows = [f'  "{name}": {json.dumps(value, sort_keys=True)}' for name, value in recipes.items()]
    return ("{\n" + ",\n".join(rows) + "\n}\n").encode()


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    data = extract()
    if args.check:
        if OUTPUT.read_bytes() != data:
            raise SystemExit(f"Stale generated recipes in {OUTPUT}")
    else:
        OUTPUT.write_bytes(data)
    print(f"{sum(COUNTS.values())} furnace recipes from Paper {PIN}")


if __name__ == "__main__":
    main()
