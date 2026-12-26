import {t} from './render/chrome.js';
import {el,button} from './explorer.js';

export function level(value) {
  if (value==='auto' || value==='full') return value;
  if (typeof value!=='string' || !/^(0|[1-9]\d{0,19})$/.test(value) || BigInt(value)>0xffffffffffffffffn)
    throw Error('Use auto, full or a non-negative integer depth');
  return {depth:value};
}

// Keep E.1 rationals exact until projection into the renderer's dbu frame.
export function region(unit,dbu,root) {
  if (!Array.isArray(unit.bbox)) return null;
  const coord=q=>Number(BigInt(q.num)*BigInt(dbu.den))/Number(BigInt(q.den)*BigInt(dbu.num));
  const rings=[];
  for (const c of unit.geometry?.contours??[])
    for (const ring of [c.outer,...c.holes]) rings.push(ring.map(p=>p.map(coord)));
  const g=unit.geometry;
  const segment=g?.kind==='segment'?[g.p.map(coord),g.q.map(coord)]:null;
  const point=g?.kind==='point'?g.p.map(coord):null;
  return {root,box:unit.bbox.map(coord),rings,segment,point,waived:!!unit.waived_by?.length};
}

export function paint(ctx,marks,sx,sy,root) {
  ctx.save();
  for (const m of marks) {
    if (root!=null && root!==m.root) continue;
    const [x,y,X,Y]=m.box;
    ctx.lineWidth=2;
    ctx.strokeStyle=ctx.fillStyle=m.waived?'#34e3ff':'#ff426b';
    // Coincident outlines share an 18px period, leaving gaps for picks and search.
    ctx.setLineDash(m.point || m.segment ? [] : m.waived?[0,9,5,4]:[7,11]);
    if (m.segment) {
      const [[a,b],[c,d]]=m.segment;
      ctx.lineCap='round';
      ctx.beginPath();
      ctx.moveTo(sx(a),sy(b));ctx.lineTo(sx(c),sy(d));
      ctx.stroke();
      for (const [u,v] of m.segment) ctx.fillRect(sx(u)-2,sy(v)-2,4,4);
      ctx.lineCap='butt';
    } else if (m.point) {
      const u=sx(m.point[0]),v=sy(m.point[1]);
      ctx.beginPath();
      ctx.moveTo(u-6,v);ctx.lineTo(u+6,v);
      ctx.moveTo(u,v-6);ctx.lineTo(u,v+6);
      ctx.stroke();
    } else if (m.rings.length) {
      ctx.beginPath();
      for (const ring of m.rings) {
        ring.forEach(([a,b],i)=>i?ctx.lineTo(sx(a),sy(b)):ctx.moveTo(sx(a),sy(b)));
        ctx.closePath();
      }
      ctx.stroke();
    } else ctx.strokeRect(sx(x),sy(Y),Math.max(4,sx(X)-sx(x)),Math.max(4,sy(y)-sy(Y)));
    if (m.waived) ctx.fillRect(sx(x)-3,sy(Y)-3,7,7);
  }
  ctx.restore();
}

const count=value=>value??'unknown';
export function counts(s) {
  const states=['satisfied','unchecked','violation','waived'];
  return states.map(k=>k+' '+count(s.state_counts?.[k])).join(' · ')+
    ' · skipped '+count(s.skipped_subcell_assertions)+' · unvisited '+count(s.unvisited_instances)+
    ' · unexecuted statements '+count(s.unexecuted_statements);
}

export function partial(top) {
  const s=top.summary;
  return !top.completed || [s.skipped_subcell_assertions,s.unvisited_instances,s.state_counts?.unchecked]
    .some(n=>String(n)!=='0') || top.instances.some(i=>i.unchecked_scope!=null);
}

export function panel(renderer,jump) {
  const list=el('findings'),tops=el('tops');
  const levelInput=el('level'),levelPreset=el('levelPreset');
  const PRESETS=new Set(['auto','full','0','1']);
  function syncLevelControl() {
    if (!levelPreset || !levelInput) return;
    const v=levelInput.value.trim();
    if (PRESETS.has(v)) {
      levelPreset.value=v;
      levelInput.hidden=true;
    } else {
      levelPreset.value='custom';
      levelInput.hidden=false;
    }
  }
  if (levelPreset && levelInput) {
    syncLevelControl();
    levelPreset.onchange=()=>{
      if (levelPreset.value==='custom') {
        levelInput.hidden=false;
        if (PRESETS.has(levelInput.value.trim()) || !levelInput.value.trim()) levelInput.value='2';
        levelInput.focus();
        levelInput.select();
      } else {
        levelInput.value=levelPreset.value;
        levelInput.hidden=true;
      }
    };
  }
  let reportShown,roots,dbu,revision,hasReport=false,stale=false,unsupported=false;
  const unsupportedNote=()=>t(
    '外部只读 GDS 不包含 Laylark 离线断言。',
    'Offline assertions are unavailable for standalone read-only GDS files.'
  );
  function label() {
    el('checkRevision').textContent=hasReport?(stale?t('已过期 · ','Stale · '):'')+t('记录 r','Recording r')+revision:'';
    el('checkRevision').classList.toggle('warning',stale);
    el('scope').hidden=!renderer.drilled || !renderer.findings?.length;
  }
  function setStale(value) {
    stale=value;
    el('check').disabled=unsupported || stale || !roots;
    label();
  }
  function clear(message='') {
    reportShown=null;list.textContent=message;
    renderer.findings=[];hasReport=false;label();
    (renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  }
  function reset(snapshot,scene) {
    unsupported=!!(snapshot?.load?.readonly_gds || scene?.readonlyGds);
    clear();
    roots=null;revision=scene?.revision;
    el('check').disabled=!scene || unsupported;
    tops.replaceChildren(new Option(t('默认顶层','Default tops'),''));
    if (!scene) return;
    dbu=snapshot.evidence.effective_dbu_um;
    roots=new Map(snapshot.manifest.logical_roots.map((r,i)=>[r.logical_root_id,i]));
    setStale(!!snapshot.status?.stale);
    for (const id of roots.keys()) tops.add(new Option(id,id));
    if (unsupported) line(unsupportedNote());
  }
  function line(text,cls='') {
    const p=document.createElement('p');
    p.textContent=text;p.className=cls;list.append(p);
  }
  function show(report) {
    clear();
    reportShown=report;
    if (!report.completed) line(t('检查未完成','Incomplete check'),'warning');
    for (const top of report.tops) {
      const id=top.check_top.logical_root_id,s=top.summary;
      line(id+' · '+count(s.check_level)+' · '+count(s.completed_instances)+'/'+count(s.expected_instances));
      if (partial(top)) line(t('顶层未完整检查','Incomplete or partially checked top'),'warning');
      line(t(counts(s).replace(/\b(satisfied|unchecked|violation|waived|skipped|unvisited|unexecuted statements|unknown)\b/g,
        key=>({satisfied:'通过',unchecked:'未检查',violation:'违规',waived:'豁免',skipped:'跳过',unvisited:'未访问','unexecuted statements':'未执行语句',unknown:'未知'})[key]),counts(s)));
      for (const d of top.diagnostics) line(d.code+' '+d.message,'warning');
      for (const s of top.by_statement) {
        if (s.skipped_count || s.unexecuted)
          button(list,(s.name??s.cls)+' · '+(s.unexecuted?'unexecuted':'skipped '+s.skipped_count),
            ()=>jump(s.loc,null,s));
      }
      for (const a of top.instances) {
        const units=a.violations.map(v=>region(v,dbu,roots.get(id)));
        for (const u of units) if (u) renderer.findings.push(u);
        const name=a.name??a.cls;
        button(list,name+' · '+t(({satisfied:'通过',unchecked:'未检查',violation:'违规',waived:'豁免'})[a.status]??a.status,a.status),()=>jump(a.loc,units.find(Boolean),a),a.unchecked_scope?.reason);
        a.violations.forEach((v,i)=>{
          const waived=v.waived_by.length>0;
          button(list,(waived?t('豁免','Waived'):t('违规','Violation'))+' '+(i+1)+' · '+name,
            ()=>jump(a.loc,units[i],v),v.unit_id).className=waived?'waived':'violation';
        });
      }
      for (const w of top.waivers)
        button(list,t('豁免 · ','Waiver · ')+w.reason+' · '+w.suppressed_count+'/'+w.hit_count,
          ()=>jump(w.loc,null,w),w.waiver_id);
    }
    hasReport=true;label();(renderer.drawOverlayOnly ?? renderer.frame).call(renderer);
  }
  function translate(){
    if(tops.options.length)tops.options[0].textContent=t('默认顶层','Default tops');
    if(reportShown)show(reportShown);
    else if(unsupported) {
      if (list.replaceChildren) list.replaceChildren();
      else list.textContent='';
      line(unsupportedNote());
    }
  }
  return {clear,reset,show,setStale,label,translate,syncLevelControl};
}
