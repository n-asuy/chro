"""Measure an isolated macOS desktop for ten minutes.

Usage: CHRO_CPU_PROBE=1 opdev python3 measure_idle_desktop.py BINARY LABEL
Requires /tmp/perf-data/{seed.sqlite,config.json}; see background-cpu.md.
Outputs private CPU samples, local dev events, and symbolized time profiles
under /tmp/chro-cpu-evidence/LABEL. Never point the profile at live data.
"""

import csv,json,os,pathlib,subprocess,sys,time,shutil,signal,sqlite3,threading,urllib.request,urllib.parse,uuid
binary=pathlib.Path(sys.argv[1]).resolve(); label=sys.argv[2]
root=pathlib.Path('/tmp/chro-cpu-evidence'); profile=pathlib.Path('/tmp/perf-data')
backend=profile/'backend'; backend.mkdir(exist_ok=True)
# Only the isolated profile is reset. Seed is a consistent copied database.
for f in backend.glob('db.sqlite*'): f.unlink()
shutil.copy2(profile/'seed.sqlite',backend/'db.sqlite')
shutil.copy2(profile/'config.json',backend/'config.json')
for name in ['sidecar-v1.json','runtime.json']:
    old=backend/name
    if old.exists(): old.unlink()
for f in ['workspace-ui-v2.json','window-state-v1.json','settings.json','desktop-instance.json']:
    p=profile/f
    if p.exists(): p.unlink()
env=os.environ.copy(); env.update(DISABLE_WORKTREE_ORPHAN_CLEANUP='1',CHRO_DEV_EVENTS='1',CHRO_PERF='1',CHRO_PERF_DIR=str(root/label/'perf'))
env.update({key: '/usr/bin/false' for key in ['CODEX_BIN','CLAUDE_BIN','GROK_BIN','PI_BIN','GEMINI_BIN','AGY_BIN','HERMES_BIN']})
(root/label).mkdir(exist_ok=True)
if (profile/'dev-events').exists(): shutil.rmtree(profile/'dev-events')
start=time.monotonic(); log=open(root/label/'launch.log','w')
proc=subprocess.Popen([str(binary),'--data-dir',str(profile)],env=env,stdout=log,stderr=log)
(root/label/'ui.pid').write_text(str(proc.pid))
server=None; rows=[]; probe_started=False

def probe_conversation():
    # The desktop sends this request for path-shaped conversation text.
    # One unresolved reference reproduces the all-registered-root fallback.
    started=time.monotonic()
    try:
        deadline=time.monotonic()+60
        while True:
            try:
                discovery=json.loads((backend/'sidecar-v1.json').read_text())
                if discovery['pid']==server:
                    break
            except (OSError,ValueError):
                pass
            if time.monotonic()>=deadline:
                raise RuntimeError('isolated server did not publish its discovery record')
            time.sleep(0.1)
        assert urllib.parse.urlsplit(discovery['base_url']).port!=4310, 'isolated server used the live port'
        config=json.loads((profile/'config.json').read_text())
        active=config['ui_state']['chro.activeProjectWorkspace']
        connection=sqlite3.connect('file:'+str(backend/'db.sqlite')+'?mode=ro',uri=True)
        task=connection.execute("SELECT r.task_id FROM task_runs r JOIN task_records t ON t.id=r.task_id JOIN project_records p ON p.id=t.project_id WHERE p.git_repo_path=? AND r.worktree_deleted=0 AND (r.workspace_path IS NOT NULL OR r.container_ref IS NOT NULL) ORDER BY r.created_at DESC LIMIT 1",(active,)).fetchone()
        connection.close()
        assert task, 'no task with a worktree under the active project'
        task_id=str(uuid.UUID(bytes=task[0])) if isinstance(task[0],bytes) else str(task[0])
        (root/label/'probe-started.json').write_text(json.dumps({'seconds':round(started-start,3),'task_id':task_id}))
        request=urllib.request.Request(discovery['base_url']+'/rpc/tasks/'+task_id+'/probe-paths',data=json.dumps({'paths':['docs/__chro_cpu_missing_reference_63e4.md']}).encode(),headers={'Authorization':'Bearer '+discovery['token'],'Content-Type':'application/json'})
        with urllib.request.urlopen(request,timeout=650) as response:
            body=response.read()
            result={'status':response.status,'response_bytes':len(body),'duration_seconds':round(time.monotonic()-started,3)}
    except Exception as error:
        result={'error':type(error).__name__,'message':str(error),'duration_seconds':round(time.monotonic()-started,3)}
    (root/label/'probe-result.json').write_text(json.dumps(result))

try:
    with open(root/label/'cpu.csv','w') as f:
        out=csv.writer(f); out.writerow(['seconds','ui_pid','server_pid','ui_cpu_pct','server_cpu_pct','server_cpu_time'])
        for i in range(121):
            deadline=start+i*5
            time.sleep(max(0,deadline-time.monotonic()))
            text=subprocess.check_output(['ps','-axo','pid=,ppid=,%cpu=,time=,command='],text=True)
            stats={}
            for line in text.splitlines():
                parts=line.strip().split(None,4)
                if len(parts)!=5: continue
                pid,ppid,cpu,used,cmd=parts
                if int(ppid)==proc.pid and '--chro-embedded-server' in cmd:
                    server=int(pid)
                if int(pid)==proc.pid or (server and int(pid)==server): stats[int(pid)]=(float(cpu),used)
            if server: (root/label/'server.pid').write_text(str(server))
            if server and not probe_started and os.environ.get('CHRO_CPU_PROBE')=='1':
                probe_started=True
                threading.Thread(target=probe_conversation,daemon=True).start()
            ui=stats.get(proc.pid,(None,None)); sv=stats.get(server,(None,None))
            elapsed=round(time.monotonic()-start,3)
            out.writerow([elapsed,proc.pid,server,ui[0],sv[0],sv[1]]); f.flush()
            rows.append([elapsed,sv[0]])
            if i in (12,72,119) and server:
                subprocess.Popen(['sample',str(server),'3','-file',str(root/label/('server-%ss.sample.txt'%int(i*5)))],stdout=log,stderr=log)
            if proc.poll() is not None: raise RuntimeError('isolated desktop exited: '+str(proc.returncode))
    values=[(s,c) for s,c in rows if c is not None]
    stable=next((s for n,(s,c) in enumerate(values) if c<20 and all(x<20 for _,x in values[n:])),None)
    report=dict(label=label,samples=len(values),stable_under_20_seconds=stable,mean_cpu_pct=sum(c for _,c in values)/len(values),last_minute_mean=sum(c for s,c in values if s>=540)/len([1 for s,c in values if s>=540]))
    (root/label/'summary.json').write_text(json.dumps(report,indent=2)); print(json.dumps(report),flush=True)
finally:
    # Only the PIDs spawned by this harness are stopped.
    proc.terminate()
    try: proc.wait(timeout=10)
    except subprocess.TimeoutExpired: proc.kill(); proc.wait()
    if server:
        try: os.kill(server,signal.SIGTERM)
        except ProcessLookupError: pass
    if (profile/'dev-events').exists(): shutil.copytree(profile/'dev-events',root/label/'dev-events',dirs_exist_ok=True)
    log.close()
