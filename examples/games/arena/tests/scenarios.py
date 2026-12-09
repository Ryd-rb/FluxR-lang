"""Deterministic endpoint playtests for the checked Relay Yard game.

Run with the qualified host already serving, its endpoint.json, your own private
credential reference, and a new output directory. This uses ordinary recorded
input and inspected native positions. It has no test-only game state controls.
"""
import argparse
import json
import math
from pathlib import Path
import sys

from endpoint import Episode, StepFailed, decode, load_client, snapshot


class Game:
    def __init__(self, episode):
        self.e = episode
        self.world = self.e.tools("spawn", project="game", seed=7)["world"]
        self.provenance = self.e.inspect(self.world, "provenance")[0]
        self.inputs, self.ticks = [], []

    def state(self):
        return [decode(value) for value in self.e.inspect(self.world)]

    def player(self):
        handle = self.state()[0]
        return next(row for row in self.e.inspect(self.world, "entities") if int(row["handle"]) == handle)

    def step(self, ticks=1, **channels):
        self.inputs.extend([snapshot(**channels)] * ticks)
        try:
            self.world, result = self.e.advance(self.world, ticks, **channels)
        except StepFailed as error:
            # Retain exact committed prefix even when this scenario fails.
            self.world = error.result["world"]
            self.ticks.extend(error.result["ticks"])
            raise
        self.ticks.extend(result["ticks"])
        return self.state()

    def walk(self, axis, target, stop_on_transition=False):
        coordinate, channel = (0, "x") if axis == "x" else (2, "z")
        scene = self.state()[2]
        for _ in range(100):
            position = self.player()["position"][coordinate]
            if abs(position-target) <= .22:
                return
            count = 1 if stop_on_transition else min(6, max(1, math.floor(abs(position-target)/.2)))
            state = self.step(count, **{channel: 1 if target > position else -1})
            if stop_on_transition and state[2] != scene:
                return
        raise AssertionError(f"ordinary movement failed to reach {axis}={target}")

    def enter_combat(self):
        player_before = self.state()[0]
        old_handles = self.state()[1]
        for _ in range(6):
            if self.step(8, action=1)[10] == 0:
                break
        self.e.check("training-target-killed", self.state()[10] == 0)
        self.walk("x", -1)
        self.walk("z", -1)
        self.e.check("relay-consumed", self.state()[8] == 1 and self.state()[11] == 0)
        self.walk("z", 4)
        self.walk("x", 4, stop_on_transition=True)
        value = self.state()
        native_handles = {int(row["handle"]) for row in self.e.inspect(self.world, "entities")}
        self.e.check("transition-preserves-player-and-inventory", value[2] == 1 and value[0] == player_before and value[8] == 1)
        self.e.check("transition-recreates-scene-generational-handles", set(old_handles).isdisjoint(native_handles) and set(value[1]).issubset(native_handles))

    def win(self):
        self.enter_combat()
        self.finish_combat()

    def finish_combat(self):
        for _ in range(8):
            if self.step(15, action=1)[16][0] == 0:
                break
        self.e.check("first-enemy-defeated", self.state()[16][0] == 0)
        self.walk("z", 1)
        self.walk("x", -3)
        self.e.check("healing-pickup-consumed", self.state()[11] == 0)
        self.walk("z", 2.8)
        self.walk("x", .2)
        for _ in range(10):
            if self.step(12, action=1)[3] != 0:
                break
        value = self.state()
        self.e.check("combat-victory", value[3] == 1 and value[16] == [0, 0] and value[6] > 0, health=value[6], enemy_hp=value[16])
        health = value[6]
        value = self.step(30)
        self.e.check("victory-suppresses-further-damage", value[3] == 1 and value[6] == health)

    def lose_restart(self):
        self.enter_combat()
        for _ in range(10):
            if self.step(64)[3] == 2:
                break
        old = self.state()
        self.e.check("deliberate-defeat", old[3] == 2 and old[6] == 0)
        value = self.step(5, x=1, action=1)
        self.e.check("defeat-blocks-revival-and-movement", value[3] == 2 and value[6] == 0 and value[19] == old[19])
        value = self.step(action=-1)
        self.e.check("restart-fresh-playable-training", value[2] == 0 and value[3] == 0 and value[6] == 10 and value[4] == 1 and value[0] != old[0])
        value = self.step(3, action=-1)
        self.e.check("restart-latches-held-key", value[4] == 1)

    def cover_occlusion(self):
        self.enter_combat()
        for _ in range(8):
            if self.step(15, action=1)[16][0] == 0:
                break
        self.e.check("first-enemy-defeated-before-cover-check", self.state()[16][0] == 0)
        self.walk("z", .75)
        self.walk("x", -.2)
        self.step(80)
        value = self.state()
        entities = self.e.inspect(self.world, "entities")
        enemy = next(row for row in entities if int(row["handle"]) == value[1][10])
        player = self.player()
        separation = ((enemy["position"][0]-player["position"][0])**2
                      + (enemy["position"][2]-player["position"][2])**2)**.5
        self.e.check("real-cover-separates-player-and-live-enemy",
                     player["position"][0] < .3 and enemy["position"][0] > 1.8
                     and separation < 3 and abs(enemy["position"][2]-player["position"][2]) < .4,
                     player=player, enemy=enemy, separation=separation)
        health, enemy_hp = value[6], value[16][1]
        value = self.step(30, action=1)
        self.e.check("real-cover-occludes-aimed-attacks", value[16][1] == enemy_hp,
                     before=enemy_hp, after=value[16][1])
        self.e.check("enemy-outside-melee-range-causes-no-damage", value[6] == health,
                     before=health, after=value[6])

    def save(self, output):
        output.write_text(json.dumps(dict(provenance=self.provenance, inputs=self.inputs,
                                         ticks=self.ticks, final_world=self.world,
                                         final_state=self.state()), indent=2)+"\n")

    def close(self):
        self.e.tools("destroy", expected=self.world)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("endpoint", type=Path)
    parser.add_argument("credential_reference", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--case", choices=["win", "lose_restart", "cover_occlusion"], required=True)
    args = parser.parse_args()
    args.output.mkdir()
    endpoint = json.loads(args.endpoint.read_text())
    credential = json.loads(args.credential_reference.read_text())
    client = load_client(endpoint["upstream_client"])
    author = client.Author(endpoint["port"], credential["author"], credential["secret"])
    episode = Episode(author, args.output/"requests.jsonl", args.case)
    episode.record("scenario_command", command=[sys.executable, *sys.argv],
                   endpoint_pid=endpoint["host_pid"], executable_sha256=endpoint["sha256"])
    game = None
    passed = False
    try:
        game = Game(episode)
        getattr(game, args.case)()
        passed = True
    finally:
        if game:
            game.save(args.output/"trace-and-outcomes.json")
            game.close()
        episode.record("scenario_finished", passed=passed, case=args.case)
        author.close()
        episode.close()
    print(json.dumps(dict(status="passed", case=args.case, output=str(args.output))))


if __name__ == "__main__":
    main()
