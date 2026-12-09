"""Independent, bounded non-image observation checks for the six FLX-028 workload obligations."""
import json
from pathlib import Path
import struct
from endpoint import decode

def f32(n):
    return struct.unpack("<f",struct.pack("<f",n))[0]

def coverage(samples, barrier, bundle):
    import hashlib
    states=[[decode(slot) for slot in row["state"]] for row in samples]
    refs={k:[] for k in ("camera","enemy","bug_repair","stateful_reload","asset","disjoint_conflicting")}
    for i,(sample,state) in enumerate(zip(samples,states)):
        cameras=[v["variant"][1] for v in sample["scene"] if v["variant"][0]==4]
        if len(cameras)!=1: continue
        eye,target,up,fov,near,far=decode(cameras[0])
        x,_,z=state[19]
        if eye==[f32(x*.5),13.,f32(11.+f32(z*.5))] and target==[f32(x*.5),0.,f32(z*.5)] and up==[0.,1.,0.] and [fov,near,far]==list(map(f32,[1.05,.1,100.])):
            refs["camera"].append(i)
        if 24 in state[17] and state[2]==1 and state[6]<10: refs["enemy"].append(i)
        if i>0:
            last=states[i-1]
            if last[11]==1 and state[11]==0 and last[2]==state[2]==1 and 0<last[6]<=7 and state[6]==last[6]+3:
                end=next((k for k in range(i+1,len(states)) if states[k][4]!=state[4]),len(states))
                if end>i+1 and all(v[11]==0 and v[6]<=10 for v in states[i:end]): refs["bug_repair"].append(i)
        if state[15]==14:refs["stateful_reload"].append(i)
    p=barrier["publication"]; t=barrier["first_tick"]["world"]
    if (barrier["state_before"]!=barrier["state_after"] or t["code_revision"]!=p["code_revision"] or int(t["tick"])!=int(p["tick"])+1):refs["stateful_reload"]=[]
    a=barrier["asset_prepared"]["receipt"]
    wh=barrier["asset_receipt"]["world"]
    audio=(bundle/"game/assets/cue-6.wav")
    if a["asset_id"]==7 and a["status"]=="Ready" and a["source"]["path"]=="cue-6.wav" and a["content_sha256"]==hashlib.sha256(audio.read_bytes()).hexdigest() and wh["asset_revision"]!=barrier["base"]["asset_revision"] and p["asset_revision"]==wh["asset_revision"]:
        refs["asset"]=["asset_prepared.receipt","asset_receipt.world.asset_revision"]
    conflict=barrier["conflict"]
    if (conflict["accepted"] is False and conflict["conflict"]=="code_conflict" and p["code_revision"]!=barrier["base"]["code_revision"] and int(p["publication_epoch"])>=int(barrier["base"]["publication_epoch"])+3):
        refs["disjoint_conflicting"]=["conflict","publication.publication_epoch"]
    return refs
