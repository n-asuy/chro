import argparse, collections, json, os, pathlib, shutil, signal, sqlite3, subprocess, time

parser=argparse.ArgumentParser()
parser.add_argument('mode',choices=['trace','measure'])
parser.add_argument('binary',type=pathlib.Path)
parser.add_argument('label')
parser.add_argument('--normal',action='store_true')
parser.add_argument('--callbacks',type=int,choices=[0,1,2],default=0)
parser.add_argument('--scroll',action='store_true')
parser.add_argument('--native-scroll',action='store_true')
parser.add_argument('--background-sessions',type=int,default=0)
parser.add_argument('--running',action='store_true')
parser.add_argument('--interaction',action='store_true')
parser.add_argument('--bundle',action='store_true')
parser.add_argument('--activate-native',action='store_true')
parser.add_argument('--setup-native-click',action='store_true')
parser.add_argument('--setup-ax-raise',action='store_true')
parser.add_argument('--background',action='store_true')
parser.add_argument('--sample',action='store_true')
parser.add_argument('--sample-phase',type=int,default=1)
parser.add_argument('--screenshot',action='store_true')
parser.add_argument('--duration-ms',type=int,default=10000)
parser.add_argument('--intervals',type=int,default=1)
parser.add_argument('--trace-delay-ms',type=int,default=0)
parser.add_argument('--attach-phase-ms',type=int,default=0)
args=parser.parse_args()
base=pathlib.Path(os.environ.get('CHRO_PERF_ROOT','/tmp/chro-ambient-1f13-evidence'));base.mkdir(parents=True,exist_ok=True)
root=base/args.label
root.mkdir(exist_ok=False)
import hashlib
(root/'build.json').write_text(json.dumps({'source':os.environ.get('CHRO_PERF_SOURCE_LABEL'),'sha256':hashlib.sha256(args.binary.read_bytes()).hexdigest(),'provenance':'recorded before launching the isolated process'},indent=2)+'\n')
profile=root/'profile'
shutil.copytree(os.environ.get('CHRO_PERF_FIXTURE_TEMPLATE','/tmp/cpu-verify/template'),profile)
repo=root/'repo'
shutil.copytree(os.environ.get('CHRO_PERF_REPO_TEMPLATE','/tmp/cpu-verify/repo'),repo)
config_path=profile/'backend/config.json'
config=json.loads(config_path.read_text())
assert not config.get('github_token'), 'fixture must have its token stripped'
import base64
old_key='files-tree-state-'+base64.b64encode(b'/tmp/cpu-verify/repo').decode()
new_key='files-tree-state-'+base64.b64encode(str(repo).encode()).decode()
if old_key in config['ui_state']: config['ui_state'][new_key]=config['ui_state'].pop(old_key)
config_path.write_text(json.dumps(config).replace('/tmp/cpu-verify/repo',str(repo)))
connection=sqlite3.connect(profile/'backend/db.sqlite')
connection.execute('UPDATE project_records SET git_repo_path=?',(str(repo),))
connection.execute('UPDATE task_runs SET workspace_path=?',(str(repo),))
connection.execute('UPDATE task_records SET worktree_path=?, home_dir=?',(str(repo),str(repo)))
task=connection.execute('SELECT id FROM task_records WHERE id IN (SELECT task_id FROM task_runs) LIMIT 1').fetchone()[0]
import uuid
task=str(uuid.UUID(bytes=task)) if isinstance(task,bytes) else task
connection.commit(); connection.close()
report=root/'idle.json'; marker=root/'idle.marker'
env={k:v for k,v in os.environ.items() if not k.startswith('CHRO_')}
env['CLAUDE_BIN']=str((pathlib.Path(__file__).parent/'tool-agent.py').resolve())
env['CLAUDE_HOME']=str(root/'claude-home')
env['CLAUDE_CONFIG_PATH']=str(root/'claude-config.json')
env.update(CHRO_PERF_IDLE_CALLBACKS=str(args.callbacks),CHRO_PERF_EXTERNAL_SCROLL=('1' if args.native_scroll else '0'),CHRO_PERF_MIN_LIVE_TASKS=str(args.background_sessions),CHRO_PERF_MIN_ENTRIES='4000',CHRO_PERF_LARGE_FIXTURE='1',CHRO_PERF_MIN_TASKS='2049',CHRO_PERF_MIN_TREE_ROWS='8257',CHRO_PERF_FOCUS_COMPOSER='1',CHRO_PERF_ACTIVATE='1',CHRO_PERF='1',CHRO_PERF_SCENARIO=('transcript-scroll' if args.scroll else 'interaction' if args.interaction else 'running-session' if args.running else 'idle'),CHRO_PERF_TASK_ID=task,
    CHRO_PERF_REPORT=str(report),CHRO_PERF_IDLE_MARKER=str(marker),CHRO_PERF_READY_MARKER=str(root/'ready.marker'),
    CHRO_PERF_INTERVALS=str(args.intervals),CHRO_PERF_IDLE_MS=('20000' if args.mode=='trace' and args.duration_ms==10000 else str(args.duration_ms)),CHRO_PERF_EXIT_AFTER_REPORT='1',CHRO_PERF_DIR=str(root/'periodic'))
if args.background:
    env.update(CHRO_PERF_ACTIVATE='0',CHRO_PERF_DEACTIVATE='1',CHRO_PERF_FOCUS_COMPOSER='0')
if args.normal:
    assert args.bundle and args.activate_native and args.setup_native_click and args.setup_ax_raise
    assert not (args.running or args.scroll or args.interaction or args.background_sessions or args.callbacks)
    env={key:value for key,value in env.items() if not key.startswith('CHRO_') and key!='GPUI_PROFILE_RENDER_PHASES'}
launch_binary=args.binary.resolve()
if args.bundle:
    import plistlib
    bundle=root/'Chro-perf.app';macos=bundle/'Contents/MacOS';macos.mkdir(parents=True)
    os.link(launch_binary,macos/'chro-gpui')
    (bundle/'Contents/Info.plist').write_bytes(plistlib.dumps({'CFBundleIdentifier':'ai.chro.performance.1f13.'+args.label,'CFBundleExecutable':'chro-gpui','CFBundleName':'Chro perf','CFBundlePackageType':'APPL','CFBundleVersion':'1','NSHighResolutionCapable':True}))
    launch_binary=macos/'chro-gpui'
log=(root/'launch.log').open('w')
launch_args=[str(launch_binary),'--data-dir',str(profile),'chro://task/'+task]
if args.bundle:
    explicit=[part for key,value in env.items() if key.startswith('CHRO_PERF') or key in ['CLAUDE_BIN','CLAUDE_HOME','CLAUDE_CONFIG_PATH','GPUI_PROFILE_RENDER_PHASES'] for part in ['--env',key+'='+value]]
    launch_args=['/usr/bin/open',*(['-g'] if args.background else []),'-n','-W',*explicit,str(bundle),'--args','--data-dir',str(profile),'chro://task/'+task]
assert not (profile/'backend/sidecar-v1.json').exists(), 'fixture contains server discovery'
assert not (profile/'single-instance-v1.json').exists(), 'fixture contains UI discovery'
launch_started=time.monotonic()
proc=subprocess.Popen(launch_args,env=env,stdout=log,stderr=log)
ui_pid=proc.pid
if args.bundle:
    instance=profile/'single-instance-v1.json'; deadline=time.monotonic()+30
    while not instance.exists() and time.monotonic()<deadline: time.sleep(.05)
    ui_pid=json.loads(instance.read_text())['pid']
assert ui_pid not in [58527,58889,58890,86403,40693,40699,40700,55214,55221,55222,77321,77338,77339,93805,93820,93821]
(root/'pid').write_text(str(ui_pid))
owned_children=[]

try:
    def native_activation():
        import ctypes,ctypes.util
        ctypes.CDLL(ctypes.util.find_library('AppKit'))
        objc=ctypes.CDLL(ctypes.util.find_library('objc'))
        objc.objc_getClass.argtypes=[ctypes.c_char_p];objc.objc_getClass.restype=ctypes.c_void_p
        objc.sel_registerName.argtypes=[ctypes.c_char_p];objc.sel_registerName.restype=ctypes.c_void_p
        send=ctypes.CFUNCTYPE(ctypes.c_void_p,ctypes.c_void_p,ctypes.c_void_p,ctypes.c_int)(('objc_msgSend',objc))
        app=send(objc.objc_getClass(b'NSRunningApplication'),objc.sel_registerName(b'runningApplicationWithProcessIdentifier:'),ui_pid)
        activate=ctypes.CFUNCTYPE(ctypes.c_bool,ctypes.c_void_p,ctypes.c_void_p,ctypes.c_ulong)(('objc_msgSend',objc))
        activated=activate(app,objc.sel_registerName(b'activateWithOptions:'),3)
        ready=root/'ready.marker';deadline=time.monotonic()+60
        while not ready.exists() and proc.poll() is None and time.monotonic()<deadline: time.sleep(.05)
        if ready.exists():
            time.sleep(.2)
            activated=activate(app,objc.sel_registerName(b'activateWithOptions:'),3)
            if args.bundle: subprocess.run(['/usr/bin/open','-a',str(bundle)],check=True)
        setup_ax = {'requested':args.setup_ax_raise}
        if args.setup_ax_raise and ready.exists():
            assert str(profile) in subprocess.check_output(['ps','-p',str(ui_pid),'-o','stat=,command='],text=True)
            ax=ctypes.CDLL(ctypes.util.find_library('ApplicationServices'))
            cf=ctypes.CDLL(ctypes.util.find_library('CoreFoundation'))
            cf.CFStringCreateWithCString.argtypes=[ctypes.c_void_p,ctypes.c_char_p,ctypes.c_uint32];cf.CFStringCreateWithCString.restype=ctypes.c_void_p
            cf.CFRelease.argtypes=[ctypes.c_void_p]
            ax.AXUIElementCreateApplication.argtypes=[ctypes.c_int];ax.AXUIElementCreateApplication.restype=ctypes.c_void_p
            ax.AXUIElementSetAttributeValue.argtypes=[ctypes.c_void_p,ctypes.c_void_p,ctypes.c_void_p];ax.AXUIElementSetAttributeValue.restype=ctypes.c_int
            ax.AXUIElementCopyAttributeValue.argtypes=[ctypes.c_void_p,ctypes.c_void_p,ctypes.POINTER(ctypes.c_void_p)];ax.AXUIElementCopyAttributeValue.restype=ctypes.c_int
            ax.AXUIElementPerformAction.argtypes=[ctypes.c_void_p,ctypes.c_void_p];ax.AXUIElementPerformAction.restype=ctypes.c_int
            application=ax.AXUIElementCreateApplication(ui_pid)
            frontmost=cf.CFStringCreateWithCString(None,b'AXFrontmost',0x08000100)
            setup_ax['frontmost_error']=ax.AXUIElementSetAttributeValue(application,frontmost,ctypes.c_void_p.in_dll(cf,'kCFBooleanTrue'))
            cf.CFRelease(frontmost)
            main=cf.CFStringCreateWithCString(None,b'AXMainWindow',0x08000100);window=ctypes.c_void_p()
            setup_ax['main_window_error']=ax.AXUIElementCopyAttributeValue(application,main,ctypes.byref(window))
            cf.CFRelease(main)
            if window.value:
                action=cf.CFStringCreateWithCString(None,b'AXRaise',0x08000100)
                setup_ax['raise_error']=ax.AXUIElementPerformAction(window,action)
                cf.CFRelease(action);cf.CFRelease(window)
            cf.CFRelease(application)
        setup_click = {'requested':args.setup_native_click,'delivered':False}
        if args.setup_native_click and ready.exists():
            # Setup only, before the existing three-second settle/measurement.
            # A real click supplies a native user activation event on newer macOS.
            # Never click unless WindowServer identifies our owned window on top.
            import plistlib
            cf=ctypes.CDLL(ctypes.util.find_library('CoreFoundation'))
            cg=ctypes.CDLL(ctypes.util.find_library('CoreGraphics'))
            cg.CGWindowListCopyWindowInfo.argtypes=[ctypes.c_uint32,ctypes.c_uint32];cg.CGWindowListCopyWindowInfo.restype=ctypes.c_void_p
            cf.CFPropertyListCreateData.argtypes=[ctypes.c_void_p,ctypes.c_void_p,ctypes.c_long,ctypes.c_ulong,ctypes.c_void_p];cf.CFPropertyListCreateData.restype=ctypes.c_void_p
            cf.CFDataGetLength.argtypes=[ctypes.c_void_p];cf.CFDataGetLength.restype=ctypes.c_long
            cf.CFDataGetBytePtr.argtypes=[ctypes.c_void_p];cf.CFDataGetBytePtr.restype=ctypes.c_void_p
            cf.CFRelease.argtypes=[ctypes.c_void_p]
            raw=cg.CGWindowListCopyWindowInfo(1,0);data=cf.CFPropertyListCreateData(None,raw,200,0,None)
            windows=plistlib.loads(ctypes.string_at(cf.CFDataGetBytePtr(data),cf.CFDataGetLength(data)))
            cf.CFRelease(data);cf.CFRelease(raw)
            own=[w for w in windows if w.get('kCGWindowOwnerPID')==ui_pid and w.get('kCGWindowLayer')==0]
            own=max(own,key=lambda w:w['kCGWindowBounds']['Width']*w['kCGWindowBounds']['Height'],default=None)
            if own:
                bounds=own['kCGWindowBounds'];x=bounds['X']+bounds['Width']*0.55;y=bounds['Y']+bounds['Height']-90
                top=next((w for w in windows if w.get('kCGWindowLayer')==0 and
                    w['kCGWindowBounds']['X']<=x<w['kCGWindowBounds']['X']+w['kCGWindowBounds']['Width'] and
                    w['kCGWindowBounds']['Y']<=y<w['kCGWindowBounds']['Y']+w['kCGWindowBounds']['Height']),None)
                setup_click['top_pid']=top.get('kCGWindowOwnerPID') if top else None
                if top and top.get('kCGWindowOwnerPID')==ui_pid:
                    class CGPoint(ctypes.Structure): _fields_=[('x',ctypes.c_double),('y',ctypes.c_double)]
                    cg.CGEventCreateMouseEvent.argtypes=[ctypes.c_void_p,ctypes.c_uint32,CGPoint,ctypes.c_uint32];cg.CGEventCreateMouseEvent.restype=ctypes.c_void_p
                    cg.CGEventPost.argtypes=[ctypes.c_uint32,ctypes.c_void_p]
                    for kind in [1,2]:
                        event=cg.CGEventCreateMouseEvent(None,kind,CGPoint(x,y),0);cg.CGEventPost(0,event);cf.CFRelease(event)
                        if kind==1: time.sleep(.1)
                    setup_click['delivered']=True
        (root/'activation.json').write_text(json.dumps({'requested_pid':ui_pid,'native_activation_accepted':bool(activated),'setup_click':setup_click,'setup_ax':setup_ax}))
    if args.activate_native:
        import threading
        threading.Thread(target=native_activation,daemon=True).start()
    if args.normal:
        from normal_cpu import observe
        sidecar=profile/'backend/sidecar-v1.json'
        deadline=time.monotonic()+30
        while not sidecar.exists() and time.monotonic()<deadline:time.sleep(.05)
        discovery=json.loads(sidecar.read_text())
        assert str(profile) in subprocess.check_output(['ps','-p',str(discovery['pid']),'-o','command='],text=True)
        owned_children.append(discovery['pid'])
        observe(ui_pid,root,profile,launch_started,args.duration_ms,args.intervals,sample_after=args.sample)
        raise SystemExit(0)
    native_errors=[]
    native_thread=None
    if args.native_scroll:
        def native_scroll_input():
            try:
                import ctypes,ctypes.util,math,plistlib
                cg=ctypes.CDLL(ctypes.util.find_library('CoreGraphics'));cf=ctypes.CDLL(ctypes.util.find_library('CoreFoundation'))
                class CGPoint(ctypes.Structure):_fields_=[('x',ctypes.c_double),('y',ctypes.c_double)]
                cg.CGEventCreateScrollWheelEvent.argtypes=[ctypes.c_void_p,ctypes.c_uint32,ctypes.c_uint32,ctypes.c_int32];cg.CGEventCreateScrollWheelEvent.restype=ctypes.c_void_p
                cg.CGEventCreateMouseEvent.argtypes=[ctypes.c_void_p,ctypes.c_uint32,CGPoint,ctypes.c_uint32];cg.CGEventCreateMouseEvent.restype=ctypes.c_void_p
                cg.CGEventSetIntegerValueField.argtypes=[ctypes.c_void_p,ctypes.c_uint32,ctypes.c_int64];cg.CGEventSetLocation.argtypes=[ctypes.c_void_p,CGPoint]
                cg.CGEventPost.argtypes=[ctypes.c_uint32,ctypes.c_void_p];cf.CFRelease.argtypes=[ctypes.c_void_p]
                ctypes.CDLL(ctypes.util.find_library('AppKit'));objc_native=ctypes.CDLL(ctypes.util.find_library('objc'))
                objc_native.objc_getClass.argtypes=[ctypes.c_char_p];objc_native.objc_getClass.restype=ctypes.c_void_p
                objc_native.sel_registerName.argtypes=[ctypes.c_char_p];objc_native.sel_registerName.restype=ctypes.c_void_p
                send_pointer=ctypes.CFUNCTYPE(ctypes.c_void_p,ctypes.c_void_p,ctypes.c_void_p)(('objc_msgSend',objc_native))
                send_pid=ctypes.CFUNCTYPE(ctypes.c_int,ctypes.c_void_p,ctypes.c_void_p)(('objc_msgSend',objc_native))
                workspace_native=send_pointer(objc_native.objc_getClass(b'NSWorkspace'),objc_native.sel_registerName(b'sharedWorkspace'))
                def post_owned(event):
                    front_native=send_pointer(workspace_native,objc_native.sel_registerName(b'frontmostApplication'))
                    if send_pid(front_native,objc_native.sel_registerName(b'processIdentifier'))!=ui_pid:
                        cf.CFRelease(event);raise RuntimeError('fixture lost foreground; stopped native input')
                    cg.CGEventPost(0,event);cf.CFRelease(event)
                # Query only this fixture's own WindowServer geometry.
                cg.CGWindowListCopyWindowInfo.argtypes=[ctypes.c_uint32,ctypes.c_uint32];cg.CGWindowListCopyWindowInfo.restype=ctypes.c_void_p
                cf.CFPropertyListCreateData.argtypes=[ctypes.c_void_p,ctypes.c_void_p,ctypes.c_long,ctypes.c_ulong,ctypes.c_void_p];cf.CFPropertyListCreateData.restype=ctypes.c_void_p
                cf.CFDataGetLength.argtypes=[ctypes.c_void_p];cf.CFDataGetLength.restype=ctypes.c_long;cf.CFDataGetBytePtr.argtypes=[ctypes.c_void_p];cf.CFDataGetBytePtr.restype=ctypes.c_void_p
                phases=[]
                for phase,label in enumerate(['wheel-scroll','trackpad-scroll','momentum-scroll','reverse-scroll']):
                    phase_marker=report.with_suffix(f'.phase-{phase}.json');deadline=time.monotonic()+70
                    while not phase_marker.exists() and proc.poll() is None and time.monotonic()<deadline:time.sleep(.002)
                    if not phase_marker.exists():raise RuntimeError('missing native phase '+label)
                    assert json.loads(phase_marker.read_text())['phase']==label
                    assert str(profile) in subprocess.check_output(['ps','-p',str(ui_pid),'-o','command='],text=True)
                    raw=cg.CGWindowListCopyWindowInfo(1,0);data=cf.CFPropertyListCreateData(None,raw,200,0,None)
                    windows=plistlib.loads(ctypes.string_at(cf.CFDataGetBytePtr(data),cf.CFDataGetLength(data)));cf.CFRelease(data);cf.CFRelease(raw)
                    own=[w for w in windows if w.get('kCGWindowOwnerPID')==ui_pid and w.get('kCGWindowLayer')==0]
                    bounds=max(own,key=lambda w:w['kCGWindowBounds']['Width']*w['kCGWindowBounds']['Height'])['kCGWindowBounds']
                    position=CGPoint(bounds['X']+bounds['Width']*.55,bounds['Y']+400)
                    move=cg.CGEventCreateMouseEvent(None,5,position,0);post_owned(move)
                    count=60 if phase==0 else 360;hz=20 if phase==0 else 120;start=time.monotonic();posted=0
                    for index in range(count):
                        time.sleep(max(0,start+index/hz-time.monotonic()))
                        delta=3 if phase==0 else round(18*math.exp(-index/85)) if phase==2 else -9 if phase==3 else 9
                        if phase>0 and index==count-1:delta=0
                        event=cg.CGEventCreateScrollWheelEvent(None,1 if phase==0 else 0,1,delta)
                        cg.CGEventSetLocation(event,position);cg.CGEventSetIntegerValueField(event,88,int(phase>0))
                        # Calibrated against NSEvent(eventWithCGEvent:): CG touch 1/2/4 -> NS 1/4/8; momentum 1/2/3 -> NS 1/4/8.
                        cg.CGEventSetIntegerValueField(event,99,0 if phase in [0,2] else 1 if index==0 else 4 if index==count-1 else 2)
                        cg.CGEventSetIntegerValueField(event,123,(1 if index==0 else 3 if index==count-1 else 2) if phase==2 else 0)
                        post_owned(event);posted+=1
                    phases.append({'phase':label,'posted_events':posted,'hz':hz,'seconds':time.monotonic()-start,'target_pid':ui_pid,'window':bounds})
                    (root/'native-input.json').write_text(json.dumps({'api':'CGEventPost HID; foreground guarded per event','phases':phases},indent=2))
            except BaseException as error:native_errors.append(repr(error))
        import threading
        native_thread=threading.Thread(target=native_scroll_input,daemon=True);native_thread.start()
    if args.background_sessions:
        import urllib.request,urllib.parse
        sidecar=profile/'backend/sidecar-v1.json';deadline=time.monotonic()+30
        while not sidecar.exists() and time.monotonic()<deadline:time.sleep(.05)
        discovery=json.loads(sidecar.read_text());assert urllib.parse.urlsplit(discovery['base_url']).port!=4310
        assert discovery['pid'] not in [93805,93820,93821,58527,58889,58890,86403,40693]
        db=sqlite3.connect(profile/'backend/db.sqlite');ids=[row[0] for row in db.execute("SELECT id FROM task_records WHERE title LIKE 'Fixture session %' ORDER BY title LIMIT ?",(args.background_sessions,))];db.close()
        for ident in ids:
            ident=str(uuid.UUID(bytes=ident)) if isinstance(ident,bytes) else ident
            payload={'prompt':'Stream deterministic tool-call performance fixture.','use_worktree':False,'executor_profile_id':{'executor':'CLAUDE_CODE','variant':'DEFAULT'}}
            request=urllib.request.Request(discovery['base_url']+'/rpc/tasks/'+ident+'/messages',data=json.dumps(payload).encode(),headers={'Content-Type':'application/json','Authorization':'Bearer '+discovery['token']})
            with urllib.request.urlopen(request,timeout=30) as response:json.load(response)
        (root/'background-started.json').write_text(json.dumps({'requested':len(ids),'protocol':'ordinary task messages; local fixture executor'}))
    if args.running:
        import urllib.request,urllib.parse
        sidecar=profile/'backend/sidecar-v1.json'
        deadline=time.monotonic()+30
        while not sidecar.exists() and time.monotonic()<deadline: time.sleep(.1)
        discovery=json.loads(sidecar.read_text())
        assert discovery['pid'] not in [86403,86424,86425,40693,40699,40700,55214,55221,55222,77321,77338,77339,93805,93820,93821]
        assert urllib.parse.urlsplit(discovery['base_url']).port!=4310
        payload={'prompt':'Stream deterministic tool-call performance fixture.','use_worktree':False,'executor_profile_id':{'executor':'CLAUDE_CODE','variant':'DEFAULT'}}
        request=urllib.request.Request(discovery['base_url']+'/rpc/tasks/'+task+'/messages',data=json.dumps(payload).encode(),headers={'Content-Type':'application/json','Authorization':'Bearer '+discovery['token']})
        with urllib.request.urlopen(request,timeout=30) as response: started=json.load(response)
        (root/'started.json').write_text(json.dumps({'task_id':task,'started':True}))
    if args.mode=='trace':
        symbols=subprocess.check_output(['nm','-n',str(args.binary.resolve())],text=True)
        suffixes=['_6Window23request_animation_frame','_6Window7refresh','_3App6notify','_3App15refresh_windows','_6Window4draw']
        names=[]
        for suffix in suffixes:
            matches=[line.split()[-1][1:] for line in symbols.splitlines() if line.split() and line.split()[-1].endswith(suffix)]
            assert len(matches)==1,(suffix,len(matches))
            names.append(matches[0])
        caret=[line.split()[-1][1:] for line in symbols.splitlines() if 'present_caret' in line and '_10WeakEntity' in line and '6update' in line]
        assert len(caret)<=1
        kinds_list=['request_animation_frame','refresh','notify','refresh_windows','draw']
        present=[line.split()[-1][1:] for line in symbols.splitlines() if line.split() and line.split()[-1].endswith('_13MetalRenderer4draw')]
        assert len(present)<=1
        if present: names.extend(present); kinds_list.append('metal_present')
        primitives=[line.split()[-1][1:] for line in symbols.splitlines() if line.split() and line.split()[-1].endswith('_13MetalRenderer15draw_primitives')]
        assert len(primitives)<=1
        if primitives and not args.running: names.extend(primitives); kinds_list.append('rasterize_scene')
        retained=[line.split()[-1][1:] for line in symbols.splitlines() if line.split() and line.split()[-1].endswith('_6Window24request_retained_repaint')]
        assert len(retained)<=1
        if retained: names.extend(retained); kinds_list.append('retained_repaint')
        if caret: names.extend(caret); kinds_list.append('caret_timer_notify')
        for kind,predicate in [('root_render',lambda x:'8any_view6render' in x and '9ChroShell' in x and '10RegionView' not in x and x.split()[-1].startswith('__RINvNtNt')), ('caret_poll',lambda x:'present_caret' in x and x.split()[-1].startswith('__RNCINvMs5_')), ('root_paint',lambda x:'MeasuredRoot' in x and '13ElementObject5paint' in x)]:
            matches=[line.split()[-1][1:] for line in symbols.splitlines() if predicate(line)]
            assert len(matches)<=1
            if matches: names.extend(matches); kinds_list.append(kind)
        if args.attach_phase_ms:
            deadline=time.monotonic()+60
            while not marker.exists() and proc.poll() is None and time.monotonic()<deadline: time.sleep(.05)
            if not marker.exists(): raise RuntimeError('no measurement marker before phased attach')
            phase_at=marker.stat().st_mtime+args.attach_phase_ms/1000
            while time.time()<phase_at and proc.poll() is None: time.sleep(.01)
        target=str(root/'trace.json')
        code='''def trace_cb(frame, location, internal_dict):
    if not os.path.exists(marker): return False
    now=time.monotonic()
    if trace_state.get("quiet_started") is None: trace_state["quiet_started"]=now
    if now-trace_state["quiet_started"] < trace_delay: return False
    if trace_state.get("counted_at") is None: trace_state["counted_at"]=now
    trace_state["hits"] += 1
    kind = kinds[location.GetBreakpoint().GetID()]
    counts[kind] += 1
    thread = frame.GetThread()
    stack = tuple(thread.GetFrameAtIndex(i).GetFunctionName() or str(thread.GetFrameAtIndex(i).GetPCAddress()) for i in range(min(thread.GetNumFrames(), 18)))
    stacks[(kind, stack)] += 1
    return trace_state["hits"] >= 400
'''
        commands=[f'process attach --pid {ui_pid}',
            'script import collections,json,time,os',
            'script counts=collections.Counter(); stacks=collections.Counter(); kinds={}; trace_state={"hits":0}; trace_started=time.monotonic(); marker='+repr(str(marker))+'; trace_delay='+repr(args.trace_delay_ms/1000),
            'script exec('+repr(code)+')']
        for name,kind in zip(names,kinds_list):
            if os.environ.get("CHRO_TRACE_KINDS") and kind not in os.environ["CHRO_TRACE_KINDS"].split(","): continue
            commands += ['script bp=lldb.debugger.GetSelectedTarget().BreakpointCreateByName('+repr(name)+')',
                'script kinds[bp.GetID()]='+repr(kind),
                'script print("BREAKPOINT",'+repr(kind)+',bp.GetNumLocations())',
                'script bp.SetScriptCallbackFunction("trace_cb")']
        commands += ['continue',
            'script result={"counts":dict(counts),"hit_cap":400,"attachment_seconds":time.monotonic()-trace_started,"elapsed_seconds":None if trace_state.get("counted_at") is None else time.monotonic()-trace_state["counted_at"],"stacks":[{"kind":k[0],"stack":list(k[1]),"hits":v} for k,v in stacks.most_common()]}; open('+repr(target)+',"w").write(json.dumps(result,indent=2))',
            'breakpoint delete --force', 'script process=lldb.debugger.GetSelectedTarget().GetProcess(); print(process.Detach() if process.GetState()==lldb.eStateStopped else "process already exited")','quit']
        command_path=root/'trace.lldb'; command_path.write_text('\n'.join(commands)+'\n')
        with (root/'lldb.log').open('w') as output:
            debugger=subprocess.run(['lldb','-b','-s',str(command_path)],stdout=output,stderr=subprocess.STDOUT,timeout=max(30,args.duration_ms/1000+15))
        print('trace',root, 'lldb_exit',debugger.returncode,flush=True)
    deadline=time.monotonic()+65
    while not marker.exists() and proc.poll() is None and time.monotonic()<deadline: time.sleep(.1)
    if not marker.exists(): raise RuntimeError('idle readiness marker did not arrive within 35 seconds')
    import ctypes,ctypes.util,plistlib
    ctypes.CDLL(ctypes.util.find_library('AppKit'))
    objc=ctypes.CDLL(ctypes.util.find_library('objc'))
    objc.objc_getClass.argtypes=[ctypes.c_char_p];objc.objc_getClass.restype=ctypes.c_void_p
    objc.sel_registerName.argtypes=[ctypes.c_char_p];objc.sel_registerName.restype=ctypes.c_void_p
    pointer_send=ctypes.CFUNCTYPE(ctypes.c_void_p,ctypes.c_void_p,ctypes.c_void_p)(('objc_msgSend',objc))
    int_send=ctypes.CFUNCTYPE(ctypes.c_int,ctypes.c_void_p,ctypes.c_void_p)(('objc_msgSend',objc))
    front=pointer_send(objc.objc_getClass(b'NSRunningApplication'),objc.sel_registerName(b'currentApplication'))
    workspace=pointer_send(objc.objc_getClass(b'NSWorkspace'),objc.sel_registerName(b'sharedWorkspace'))
    front=pointer_send(workspace,objc.sel_registerName(b'frontmostApplication'))
    front_pid=int_send(front,objc.sel_registerName(b'processIdentifier'))
    (root/'foreground.json').write_text(json.dumps({'frontmost_pid':front_pid,'fixture_pid':ui_pid,'fixture_foreground':front_pid==ui_pid}))
    cf=ctypes.CDLL(ctypes.util.find_library('CoreFoundation'));cg=ctypes.CDLL(ctypes.util.find_library('CoreGraphics'))
    cg.CGWindowListCopyWindowInfo.argtypes=[ctypes.c_uint32,ctypes.c_uint32];cg.CGWindowListCopyWindowInfo.restype=ctypes.c_void_p
    cf.CFPropertyListCreateData.argtypes=[ctypes.c_void_p,ctypes.c_void_p,ctypes.c_long,ctypes.c_ulong,ctypes.c_void_p];cf.CFPropertyListCreateData.restype=ctypes.c_void_p
    cf.CFDataGetLength.argtypes=[ctypes.c_void_p];cf.CFDataGetLength.restype=ctypes.c_long
    cf.CFDataGetBytePtr.argtypes=[ctypes.c_void_p];cf.CFDataGetBytePtr.restype=ctypes.c_void_p
    cf.CFRelease.argtypes=[ctypes.c_void_p]
    raw=cg.CGWindowListCopyWindowInfo(0,0);data=cf.CFPropertyListCreateData(None,raw,200,0,None)
    all_windows=plistlib.loads(ctypes.string_at(cf.CFDataGetBytePtr(data),cf.CFDataGetLength(data)));cf.CFRelease(data);cf.CFRelease(raw)
    windows=[w for w in all_windows if w.get('kCGWindowOwnerPID')==ui_pid and w.get('kCGWindowLayer')==0]
    largest=max(windows,key=lambda w:w['kCGWindowBounds']['Width']*w['kCGWindowBounds']['Height'],default={'kCGWindowBounds':{},'kCGWindowNumber':None})
    geometry={'bounds':dict(largest['kCGWindowBounds']),'window_id':largest['kCGWindowNumber'],'owned_main_windows':[{'bounds':dict(w['kCGWindowBounds']),'id':w['kCGWindowNumber'],'on_screen':w.get('kCGWindowIsOnscreen')} for w in windows]}
    (root/'geometry.json').write_text(json.dumps(geometry,indent=2))
    if args.screenshot:
        subprocess.run(['/usr/sbin/screencapture','-x','-l',str(geometry['window_id']),str(root/'screen.png')],check=True)
    discovery=json.loads((profile/'backend/sidecar-v1.json').read_text())
    import urllib.parse
    assert urllib.parse.urlsplit(discovery['base_url']).port!=4310
    assert discovery['pid'] not in [86403,86424,86425,40693,40699,40700,55214,55221,55222,77321,77338,77339,93805,93820,93821]
    owned_children.append(discovery['pid'])
    if args.sample:
        deadline=time.monotonic()+65
        while not marker.exists() and proc.poll() is None and time.monotonic()<deadline: time.sleep(.02)
        target=marker.stat().st_mtime+args.sample_phase*3.1+.15
        time.sleep(max(0,target-time.time()))
        subprocess.run(['/usr/bin/sample',str(ui_pid),'3','1','-file',str(root/'sample.txt')],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True)
    try: proc.wait(timeout=max(20,args.duration_ms*args.intervals/1000+10))
    except subprocess.TimeoutExpired:
        if not report.exists(): raise RuntimeError('isolated app did not report')
    if native_thread:
        native_thread.join(timeout=5)
        if native_errors:raise RuntimeError(native_errors)
    if report.exists():
        result=json.loads(report.read_text())
        summary={k:result.get(k) for k in ['interaction_cases','region_renders','transcript_projection_synced','fixture_ready','error','main_thread_cpu_pct','idle_fps','root_frames','render_work_ms_per_frame','window_active','window_active_at_start','activation_changes_during_interval','composer_focused_at_start','composer_focused_at_end','task_running_at_start','task_running_at_end','stream_progressed','entries_at_start','entries_at_end','window_frames','retained_frames','window_work_ms_per_frame','display_callbacks','process_cpu_pct','edge_frames','edge_fps','edge_retained_frames','edge_work_ms_per_frame']}
        summary['bundled_launch']=args.bundle
        summary['background_requested']=args.background
        (root/'summary.json').write_text(json.dumps(summary,indent=2))
        print(json.dumps({k:v for k,v in summary.items() if k not in ['interaction_cases','region_renders']}),flush=True)
    else: raise RuntimeError('no idle report')
finally:
    if args.bundle:
        assert ui_pid not in [58527,58889,58890,86403,40693,40699,40700,55214,55221,55222,77321,77338,77339,93805,93820,93821]
        identity=subprocess.run(['ps','-p',str(ui_pid),'-o','stat=,command='],capture_output=True,text=True)
        if identity.returncode==0 and identity.stdout.strip() and not identity.stdout.split()[0].startswith('Z'):
            assert str(profile) in identity.stdout, 'UI process identity changed'
            try: os.kill(ui_pid,signal.SIGTERM)
            except ProcessLookupError: pass
    if proc.poll() is None:
        proc.terminate()
        try: proc.wait(timeout=5)
        except subprocess.TimeoutExpired: proc.kill(); proc.wait()
    for child in owned_children:
        identity=subprocess.run(['ps','-p',str(child),'-o','stat=,command='],capture_output=True,text=True)
        if identity.returncode==0 and identity.stdout.strip() and not identity.stdout.split()[0].startswith('Z'):
            assert str(profile) in identity.stdout, 'server process identity changed'
            try: os.kill(child,signal.SIGTERM)
            except ProcessLookupError: pass
    log.close()
