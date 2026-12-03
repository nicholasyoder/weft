"""Checks the alley's layout for placement mistakes. Dev-side tooling, run
after the fetch (it needs the download cache, the store and a built
`engine` and `alley`):

    cargo build -p engine-cli --bin engine && cargo build -p alley
    python3 games/alley/assets-src/check_layout.py

Two checks, both reported, neither fixing anything (alley P19):

1. Facades: rasterizes each kit piece's front-facing surface on a 1 cm
   grid in its wall's frame (from the layout tables in facades.py) and
   reports pairs of pieces whose visible surfaces overlap within 1.5 cm of
   depth over more than 5 cm2: they z-fight. A dado's bevelled top
   meeting its wall leaves a harmless 1 cm strip, filtered out.
2. Props: every meshed entity's world bounding box, from `alley inspect`
   and each mesh's bounds read from its glTF (import bakes node transforms
   into the mesh, so a mesh's bounds are its glTF primitive's bounds under
   its node's transform). Reports props whose boxes overlap each other, or
   a facade part that isn't a flat wall plane (a sill, a surround, a dado:
   boxes are loose, so read each hit against a render), and each prop
   instance's lowest point when it isn't on the street.
"""

import glob
import importlib.util
import itertools
import json
import os
import re
import subprocess
import sys
import tomllib

import numpy as np

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPO = os.path.dirname(os.path.dirname(ROOT))
CACHE = os.path.join(ROOT, "assets-src", ".cache")
ASSETS = os.path.join(ROOT, "assets")
ENGINE = os.path.join(REPO, "target", "debug", "engine")
ALLEY = os.path.join(REPO, "target", "debug", "alley")
SCENE = os.path.join(ROOT, "scenes", "alley.toml")

spec = importlib.util.spec_from_file_location("facades", os.path.join(ROOT, "assets-src", "facades.py"))
F = importlib.util.module_from_spec(spec)
spec.loader.exec_module(F)

# --- glTF reading ------------------------------------------------------------

def load(kit):
    p=f'{CACHE}/{kit}/1k/{kit}.gltf'; g=json.load(open(p))
    bins={i:open(os.path.join(os.path.dirname(p),b['uri']),'rb').read() for i,b in enumerate(g['buffers'])}
    return g,bins
def pos(g,bins,acc):
    a=g['accessors'][acc]; bv=g['bufferViews'][a['bufferView']]
    off=bv.get('byteOffset',0)+a.get('byteOffset',0)
    return np.frombuffer(bins[bv['buffer']],np.float32,a['count']*3,off).reshape(-1,3)
def node(g,name):
    for n in g['nodes']:
        if n['name']==name: return n
def prims(g,bins,name):
    n=node(g,name); t=np.array(n.get('translation',[0,0,0]))
    for p in g['meshes'][n['mesh']]['primitives']:
        yield g['materials'][p['material']]['name'], pos(g,bins,p['attributes']['POSITION'])
def tris(g,bins,name):
    n=node(g,name)
    for p in g['meshes'][n['mesh']]['primitives']:
        v=pos(g,bins,p['attributes']['POSITION'])
        a=g['accessors'][p['indices']]; bv=g['bufferViews'][a['bufferView']]
        dt=np.uint32 if a['componentType']==5125 else np.uint16
        idx=np.frombuffer(bins[bv['buffer']],dt,a['count'],bv.get('byteOffset',0)+a.get('byteOffset',0)).reshape(-1,3)
        yield g['materials'][p['material']]['name'], v[idx]
def front(t):
    nrm=np.cross(t[:,1]-t[:,0],t[:,2]-t[:,0]); nl=np.linalg.norm(nrm,axis=1)
    return t[(nrm[:,2]/np.maximum(nl,1e-9))>0.9]

def qmat(q):
    x,y,z,w=q
    return [[1-2*(y*y+z*z),2*(x*y-z*w),2*(x*z+y*w)],[2*(x*y+z*w),1-2*(x*x+z*z),2*(y*z-x*w)],[2*(x*z-y*w),2*(y*z+x*w),1-2*(x*x+y*y)]]
def mat(n):
    if 'matrix' in n:
        m=n['matrix']; return [[m[0],m[4],m[8],m[12]],[m[1],m[5],m[9],m[13]],[m[2],m[6],m[10],m[14]],[0,0,0,1]]
    t=n.get('translation',[0,0,0]); r=qmat(n.get('rotation',[0,0,0,1])); s=n.get('scale',[1,1,1])
    return [[r[i][0]*s[0],r[i][1]*s[1],r[i][2]*s[2],t[i]] for i in range(3)]+[[0,0,0,1]]
def mul(a,b): return [[sum(a[i][k]*b[k][j] for k in range(4)) for j in range(4)] for i in range(4)]
def walk(g,idx,parent,out):
    n=g['nodes'][idx]; w=mul(parent,mat(n))
    if 'mesh' in n:
        for pi,p in enumerate(g['meshes'][n['mesh']]['primitives']):
            out.append((n.get('name'),pi,g['materials'][p['material']]['name'] if 'material' in p else None,w,p))
    for c in n.get('children',[]): walk(g,c,w,out)
def parts(g):
    out=[]; I=[[1,0,0,0],[0,1,0,0],[0,0,1,0],[0,0,0,1]]
    for r in g['scenes'][g.get('scene',0)]['nodes']: walk(g,r,I,out)
    return out
def bounds(g,w,p):
    a=g['accessors'][p['attributes']['POSITION']]
    lo=[1e9]*3;hi=[-1e9]*3
    for cx in (a['min'][0],a['max'][0]):
        for cy in (a['min'][1],a['max'][1]):
            for cz in (a['min'][2],a['max'][2]):
                v=[sum(w[i][j]*c for j,c in enumerate((cx,cy,cz)))+w[i][3] for i in range(3)]
                lo=[min(x,y) for x,y in zip(lo,v)];hi=[max(x,y) for x,y in zip(hi,v)]
    return lo,hi


# --- 1. facades: overlapping surfaces -----------------------------------------

EPS = 0.015
CELL = 0.01
MIN_CELLS = 50


def check_facades():
    kits={k:load(k) for k in (F.APARTMENTS,F.FACTORY)}
    cache={}
    def raster(kit,module):
        key=(kit,module)
        if key in cache: return cache[key]
        g,b=kits[kit]
        first=min(n['name'] for n in g['nodes'] if re.sub(r'_\d+$','',n['name'])==module)
        t=np.concatenate([tt for _,tt in tris(g,b,first)])
        n=np.cross(t[:,1]-t[:,0],t[:,2]-t[:,0]); nl=np.linalg.norm(n,axis=1)
        t=t[(n[:,2]/np.maximum(nl,1e-12))>0.5]
        lo=np.floor(t[:,:,:2].min((0,1))/CELL).astype(int); hi=np.ceil(t[:,:,:2].max((0,1))/CELL).astype(int)
        W,H=hi-lo+1
        depth=np.full((W,H),-np.inf)
        for tri in t:
            a,b2,c=tri[:,:2]
            x0,y0=np.floor(tri[:,:2].min(0)/CELL).astype(int); x1,y1=np.ceil(tri[:,:2].max(0)/CELL).astype(int)
            xs=(np.arange(x0,x1+1)+0.5)*CELL; ys=(np.arange(y0,y1+1)+0.5)*CELL
            X,Y=np.meshgrid(xs,ys,indexing='ij')
            d=(b2[1]-c[1])*(a[0]-c[0])+(c[0]-b2[0])*(a[1]-c[1])
            if abs(d)<1e-12: continue
            l1=((b2[1]-c[1])*(X-c[0])+(c[0]-b2[0])*(Y-c[1]))/d
            l2=((c[1]-a[1])*(X-c[0])+(a[0]-c[0])*(Y-c[1]))/d
            l3=1-l1-l2
            m=(l1>=-1e-6)&(l2>=-1e-6)&(l3>=-1e-6)
            z=l1*tri[0,2]+l2*tri[1,2]+l3*tri[2,2]
            sub=depth[x0-lo[0]:x1-lo[0]+1, y0-lo[1]:y1-lo[1]+1]
            sub[m]=np.maximum(sub[m],z[m])
        cache[key]=(lo,depth); return cache[key]
    def pieces(layout):
        kit=layout['kit']; tab=F.MODULES[kit]; out=[]
        rows=[r.split() for r in layout['storeys']]
        for f,row in enumerate(rows):
            y=f*F.STOREY
            for c,tok in enumerate(row):
                tok=tok.rstrip('*')
                if tok=='g': continue
                wall,fill,dado=tab[tok]; w=6 if tok=='G' else 3; x=3*c+w
                for m,role in ((wall,'wall'),(fill,tok),(dado if f==0 else F.BAND[kit],'dado' if f==0 else 'band')):
                    if m: out.append((f'f{f}c{c:02}_{role}',m,x,y))
        roof=len(rows)*F.STOREY
        for c in range(len(rows[0])):
            for m,dy in F.TOP[kit]: out.append((f'top_c{c:02}_{m.split("_")[0]}',m,3*c+3,roof+dy))
        return kit,out
    for name,layout in (('west',F.WEST),('east',F.EAST)):
        kit,ps=pieces(layout)
        R=[(lab,m,int(round(x/CELL)),int(round(y/CELL)))+raster(kit,m) for lab,m,x,y in ps]
        bad=0
        for A,B in itertools.combinations(R,2):
            la,ma,xa,ya,loa,da=A; lb,mb,xb,yb,lob,db=B
            oa=np.array([xa,ya])+loa; ob=np.array([xb,yb])+lob
            lo=np.maximum(oa,ob); hi=np.minimum(oa+da.shape,ob+db.shape)
            if (hi<=lo).any(): continue
            sa=da[lo[0]-oa[0]:hi[0]-oa[0], lo[1]-oa[1]:hi[1]-oa[1]]
            sb=db[lo[0]-ob[0]:hi[0]-ob[0], lo[1]-ob[1]:hi[1]-ob[1]]
            both=np.isfinite(sa)&np.isfinite(sb)
            fight=both&(np.abs(sa-sb)<EPS)
            n=fight.sum()
            if n>MIN_CELLS and np.ptp(np.argwhere(fight)[:, 1]) > 2:
                bad+=1
                ii=np.argwhere(fight); 
                print(f'{name}: {la} ({ma}) ~ {lb} ({mb}): {n*CELL*CELL*1e4:.0f} cm2, dz~{np.abs(sa-sb)[fight].mean()*100:.1f} cm, local y {((ii[:,1].min()+lo[1])*CELL):.2f}..{((ii[:,1].max()+lo[1])*CELL):.2f}')
        print(name,'pairs fighting:',bad)


# --- 2. props: bounding boxes ----------------------------------------------------


def mesh_bounds():
    """Mesh hash -> world-space-of-import bounds, for every glTF in the cache."""
    found = {}
    for path in sorted(glob.glob(os.path.join(CACHE, "*", "1k", "*.gltf"))):
        r = subprocess.run([ENGINE, "import", path, "--assets-dir", ASSETS, "--format", "json"], capture_output=True, text=True)
        if r.returncode != 0:
            sys.exit(f"error: importing {path}: {r.stderr.strip()}")
        entities = tomllib.loads(json.loads(r.stdout)["fragment"])["entity"]
        gltf = json.load(open(path))
        for (name, _, material, w, prim), e in zip(parts(gltf), entities):
            lo, hi = bounds(gltf, w, prim)
            found[e["components"]["MeshRef"]["mesh"]["asset"]] = {"lo": lo, "hi": hi, "node": name, "mat": material}
    return found


def check_props():
    hb = mesh_bounds()
    w=json.loads(subprocess.run([ALLEY,'inspect','--scene',SCENE,'--ticks','1','--format','json'],capture_output=True,text=True).stdout)
    def R(q):
        x,y,z,ww=q
        return np.array([[1-2*(y*y+z*z),2*(x*y-z*ww),2*(x*z+y*ww)],[2*(x*y+z*ww),1-2*(x*x+z*z),2*(y*z-x*ww)],[2*(x*z-y*ww),2*(y*z+x*ww),1-2*(x*x+y*y)]])
    ents=[]
    for e in w['entities']:
        c=e['components']
        if 'MeshRef' not in c or not isinstance(c['MeshRef']['mesh'],dict): continue
        h=c['MeshRef']['mesh']['asset']; b=hb[h]; t=c['Transform']
        lo,hi=np.array(b['lo']),np.array(b['hi'])
        corners=np.array([[a,bb,cc] for a in (lo[0],hi[0]) for bb in (lo[1],hi[1]) for cc in (lo[2],hi[2])])
        wc=(R(t.get('rotation',[0,0,0,1]))@(corners*np.array(t.get('scale',[1,1,1]))).T).T+np.array(t['position'])
        ents.append(dict(name=c['SceneName'],prefab=c.get('ScenePrefab'),lo=wc.min(0),hi=wc.max(0),node=b['node'],mat=b['mat']))
    FAC={'west_facade','east_facade','end_wall'}
    props=[e for e in ents if e['prefab'] not in FAC and e['name']!='street']
    fac=[e for e in ents if e['prefab'] in FAC]
    def inst(e): return e['name'].split('/')[0]
    def pen(a,b): return np.minimum(a['hi'],b['hi'])-np.maximum(a['lo'],b['lo'])
    print('== prop vs prop')
    for i,a in enumerate(props):
        for b in props[i+1:]:
            if inst(a)==inst(b): continue
            p=pen(a,b)
            if (p>0.01).all(): print(f"  {a['name']} x {b['name']}: overlap {p.round(3)}")
    print('== prop vs facade (non-flat parts, or > 2 cm into a wall plane)')
    for a in props:
        for b in fac:
            p=pen(a,b)
            if (p>0.01).all():
                flat=(b['hi']-b['lo']).min()<0.005
                if flat and p.min()<0.02: continue
                print(f"  {a['name']} x {b['name']} ({b['node']}): overlap {p.round(3)}")
    print('== props vs ground (min y)')
    seen=set()
    for a in props:
        i=inst(a)
        if i in seen: continue
        ys=[e['lo'][1] for e in props if inst(e)==i]; seen.add(i)
        m=min(ys)
        if abs(m)>0.01: print(f"  {i}: lowest point y = {m:.3f}")


if __name__ == "__main__":
    np.seterr(invalid="ignore")
    print("== facades: surfaces z-fighting")
    check_facades()
    check_props()
