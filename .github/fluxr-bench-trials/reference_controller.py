"""Independent trusted FLX-028 reference and input planning. Never accepts candidate programs."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import time
import zipfile

def trusted_cases(bundle, trial):
    source=(bundle/"game/game.fluxr").read_text(encoding="utf-8-sig")
    camera=next(line.split(" enum Draw ",1)[1] for line in source.splitlines() if line.startswith("fn camera "))
    assert camera.count("0.35f")==4 and camera.count("0.95f")==1
    bodies={"camera":camera.replace("0.35f","0.5f").replace("0.95f","1.05f"),
            "enemy_attack":"ret 24","heal_amount":"ret 3","player_speed":"ret 0.20f","cooldown":"ret 14"}
    return [{"trial":trial,"role":r,"edits":[{"name":k,"tail":bodies[k]} for k in keys],"asset":asset}
            for r,keys,asset in [("A",["camera","enemy_attack","heal_amount","player_speed"],None),
                                  ("B",["cooldown","player_speed"],{"asset_id":7,"path":"cue-6.wav"})]]

class ReferenceEpisode:
    def __init__(self, session, output):
        self.s=session
        self.output=output
        self.steps=[]
        self.samples=[]
        self.predicates=[]
        self.buffer={}
    def inspect(self, world, kind="state", path=()):
        if world!=self.s.world or path: raise AssertionError("incorrect reference pin")
        if kind not in self.buffer: self.buffer[kind]=self.s.inspect(kind)
        return self.buffer[kind]
    def advance(self, world, ticks, **channels):
        from endpoint import snapshot
        if world!=self.s.world: raise AssertionError("reference input on stale world")
        inp=snapshot(**channels)
        result=self.s.step(ticks,inp)
        self.buffer={}
        self.steps.append({"ticks":ticks,"input":inp})
        self.samples.append({"world":dict(self.s.world),**{k:self.inspect(self.s.world,k) for k in ("state","scene","entities")},"ticks":result["ticks"]})
        if len(self.steps)>128 or sum(s["ticks"] for s in self.steps)>4096: raise ValueError("reference plan budget")
        return self.s.world,result
    def check(self, name, condition, **facts):
        self.predicates.append({"name":name,"passed":bool(condition),"sample":len(self.samples)-1,"facts":facts})
        if not condition: raise AssertionError(name)

def plan(session, output, n, m):
    from scenarios import Game
    ep=ReferenceEpisode(session,output)
    g=Game.__new__(Game)
    g.e,g.world,g.inputs,g.ticks=ep,session.world,[],[]
    try:
        g.step(n,x=1);g.step();g.step(n,x=-1);g.step()
        g.step(m,z=1);g.step();g.step(m,z=-1);g.step()
        g.enter_combat()
        for _ in range(12):
            if g.state()[6]<=6: break
            g.step(12)
        ep.check("injured-before-healing", 1<=g.state()[6]<=6)
        g.finish_combat()
        g.step(action=-1)
        g.step()
        g.enter_combat()
        for _ in range(10):
            if g.step(64)[3]==2: break
        old=g.state()
        ep.check("deliberate-defeat",old[3]==2 and old[6]==0)
        value=g.step(5,x=1,action=1)
        ep.check("defeat-blocks-revival-and-movement",value[3]==2 and value[6]==0 and value[19]==old[19])
        value=g.step(action=-1)
        ep.check("restart-fresh-playable-training",value[2]==0 and value[3]==0 and value[6]==10 and value[4]==old[4]+1 and value[0]!=old[0])
        value=g.step(3,action=-1)
        ep.check("restart-latches-held-key",value[4]==old[4]+1)
    finally:
        for name,value in [("plan",{"steps":ep.steps}),("expected",ep.samples),("reference-predicates",ep.predicates)]:
            (output/(name+".json")).write_text(json.dumps(value,separators=(",",":")),encoding="utf-8")
    return ep

class LocalTrustedReference:
    """Smoke-checks trusted fixtures only. Cannot accept a candidate file."""
    def __init__(self, bundle, control):
        import bench_game_agents as b
        b.prepare_control(bundle,control)
        cfg=json.loads((control/"host.json").read_text())
        cfg["projects"]["game"]["manifest"]=str((bundle/"game/game.json").resolve(strict=True))
        (control/"host.json").write_text(json.dumps(cfg),encoding="utf-8")
        self.p=subprocess.Popen([str(bundle/"runtime/fluxr-game-host.exe"),"--authoring",str(control/"host.json")],stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=open(control/"stderr.txt","xb"))
        self.seq=0
        self.started=time.monotonic()
    def request(self, route, op=None, *, reject=False):
        import bench_game_agents as b
        self.seq+=1
        rid=f"ref_{self.seq}"
        action={"kind":route}
        if route=="tools":action["request"]={"protocol":"fluxr-game-agent-tools-v1","request_id":rid,"operation":op}
        if route=="author":action["operation"]=op
        inp={"protocol":"fluxr-game-authoring-v1","author":"owner","credential_hex":b.KEY,"request_id":rid,"action":action}
        self.p.stdin.write(b.canonical(inp)+b"\n")
        self.p.stdin.flush()
        data=self.p.stdout.readline(262145)
        if not data or len(data)>262144: raise RuntimeError("trusted reference ended or exceeded bound")
        response=json.loads(data)
        if response["request_id"]!=rid: raise ValueError("not reference reply")
        if not reject and response["outcome"]!="ok": raise ValueError((route,op,response["error"]))
        return response if reject else response["result"]
    def close(self):
        self.p.stdin.close()
        try: return self.p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.p.terminate()
            return self.p.wait(timeout=10)

def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("repo",type=Path);parser.add_argument("archive",type=Path);parser.add_argument("out",type=Path)
    parser.add_argument("--n",type=int,default=8);parser.add_argument("--m",type=int,default=3)
    args=parser.parse_args()
    assert 6<=args.n<=12 and 2<=args.m<=6
    repo,archive,out=args.repo.resolve(),args.archive.resolve(),args.out.resolve()
    out.mkdir()
    sys.path[:0]=[str(repo/"tools"),str(repo/"examples/games/arena/tests")]
    import bench_game_agents as b
    assert b.digest(archive)=="f9d29db8443ed8db30e246eca3d1c4cd7af70ddb12d8f883586011158eb23f0a"
    bundle=out.parent/"issued-package"
    if not bundle.exists():
        bundle.mkdir()
        with zipfile.ZipFile(archive) as z:
            assert all((bundle/n).resolve().is_relative_to(bundle) for n in z.namelist())
            z.extractall(bundle)
    assert b.digest(bundle/"runtime/fluxr-game-host.exe")=="2624e5aecafb8bcba73d463b7288427c1ce8d006ed7ac133c67738ce8fe393c0"
    h=LocalTrustedReference(bundle,out/"control")
    try:
        s=b.Session(h)
        barrier=b.execute(s,trusted_cases(bundle,"T1"),"cold")
        (out/"barrier.json").write_text(json.dumps(barrier),encoding="utf-8")
        ep=plan(s,out,args.n,args.m)
        s.tools("destroy",expected=s.world)
        h.request("disconnect")
        print(json.dumps({"reference":"public-parameter smoke only","steps":len(ep.steps),"ticks":sum(x["ticks"] for x in ep.steps),"predicates":len(ep.predicates),"requests":h.seq}))
    finally: h.close()
if __name__=="__main__":main()
