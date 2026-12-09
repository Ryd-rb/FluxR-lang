"""Replay a sealed arena input record through bounded existing Input/Step calls."""
import argparse
import json
from pathlib import Path
import struct
import sys

from endpoint import Episode, decode, load_client, snapshot


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("endpoint",type=Path)
    parser.add_argument("credential_reference",type=Path)
    parser.add_argument("record",type=Path)
    parser.add_argument("output",type=Path)
    args=parser.parse_args()
    args.output.mkdir()
    record=json.loads(args.record.read_text())
    if record["schema"]!="relay-yard-input-record-v1":raise ValueError("unsupported arena record")
    endpoint=json.loads(args.endpoint.read_text())
    credential=json.loads(args.credential_reference.read_text())
    client=load_client(endpoint["upstream_client"])
    author=client.Author(endpoint["port"],credential["author"],credential["secret"])
    e=Episode(author,args.output/"requests.jsonl","sealed full-game input replay")
    e.record("replay_command",command=[sys.executable,*sys.argv],host_pid=endpoint["host_pid"])
    w=None
    try:
        w=e.tools("spawn",project="game",seed=record["provenance"]["seed"])["world"]
        provenance=e.inspect(w,"provenance")[0]
        e.check("exact-replay-provenance",provenance==record["provenance"])
        hashes=[];offset=0
        while offset<len(record["inputs"]):
            value=record["inputs"][offset]
            channels=dict(zip(["x","z","turn","action"],
                [struct.unpack("<f",struct.pack("<I",bits))[0] for bits in value["axes"]]))
            if snapshot(**channels)!=value:
                raise ValueError("record needs unsupported non-axis input; no silent projection")
            count=1
            while count<128 and offset+count<len(record["inputs"]) and record["inputs"][offset+count]==value:
                count+=1
            w,result=e.advance(w,count,**channels)
            hashes.extend(row["semantic_hash"] for row in result["ticks"])
            offset+=count
        state=[decode(v) for v in e.inspect(w)]
        e.check("every-final-scenario-tick-reproduces",hashes==record["semantic_hashes"],ticks=len(hashes))
        e.check("final-independent-outcome-reproduces",state[2:]==record["expected_state_tail"],state=state[2:])
        (args.output/"result.json").write_text(json.dumps(dict(status="passed",ticks=len(hashes),world=w),indent=2)+"\n")
        print(json.dumps(dict(status="passed",record=str(args.record),ticks=len(hashes))))
    finally:
        if w:e.tools("destroy",expected=w)
        author.close();e.close()


if __name__=="__main__":main()
