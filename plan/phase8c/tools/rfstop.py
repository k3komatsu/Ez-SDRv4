import sys,re,json,statistics as st
mon,line=sys.argv[1],sys.argv[2]
j=json.loads(line); cut=j['record']['cut']*1e3
v=[(float(m.group(1)),float(m.group(2))) for m in re.finditer(r'MON host_ms=\S+ epoch_ms=(\S+) dbfs=(\S+)',open(mon).read())]
v=v[1:]  # the first window is a start transient (2026-12-15 gate)
quiet=st.median([d for t,d in v if t < v[0][0]+5000])
thr=quiet+10
pre=[d for t,d in v if cut-2000 < t < cut]
post=[(t,d) for t,d in v if t>=cut]
last=max((t for t,d in post if d>thr), default=None)
covered=bool(post) and post[-1][0] >= cut+3000  # the monitor must run past the cut by more than the lease bound (2026-12-16 Astra)
gaps=max(b[0]-a[0] for a,b in zip(v,v[1:]))
ms=open(mon).read(); monsum=re.search(r'MONSUM.*',ms)
print(json.dumps({"cut":j['cut'],"rate":j['rate'],"quiet_db":quiet,"pre_cut_median_db":st.median(pre) if pre else None,"rf_stop_after_cut_s":(round((last-cut)/1e3+0.01,3) if last else 0.0) if covered else None,"monitor_covered":covered,
 "windows_after_cut":len(post),"max_ts_step_ms":round(gaps,1),"monsum":monsum.group(0) if monsum else None,
 "dl_after_cut_s":j['device_lost_after_cut_s'],"run_end_after_cut_s":j['run_end_after_cut_s'],"device_lost":[d.get('message','')[:80] for d in j['device_lost']],"ends":j['ends'],"termination":j['termination'],"record":{k:v for k,v in j['record'].items() if k!='steps'}}))
