#!/usr/bin/env python3
import json,os,sys,time,uuid
if '--version' in sys.argv: print('claude-code 2.43.0');sys.exit()
if sys.argv[1:3]==['auth','status']: print(json.dumps({'loggedIn':True}));sys.exit()
if '--output-format' in sys.argv and sys.argv[sys.argv.index('--output-format')+1]=='text': print('Tool stream performance fixture');sys.exit()
session=str(uuid.uuid4())
def emit(x): print(json.dumps(x),flush=True)
emit({'type':'system','subtype':'init','session_id':session})
# Full tool_use/tool_result pairs, one per second, through the ordinary executor.
# No text flood, no file writes, no network or model requests.
for i in range(75):
 ident='perf-tool-'+str(i)
 emit({'type':'assistant','message':{'id':'perf-message-'+str(i),'role':'assistant','model':'fixture','content':[{'type':'tool_use','id':ident,'name':'Read','input':{'file_path':'README.md'}}]}})
 time.sleep(.5)
 emit({'type':'user','message':{'role':'user','content':[{'type':'tool_result','tool_use_id':ident,'content':'Fixture tool result '+str(i),'is_error':False}]}})
 time.sleep(.5)
emit({'type':'result','subtype':'success','is_error':False,'result':'Complete','session_id':session})
