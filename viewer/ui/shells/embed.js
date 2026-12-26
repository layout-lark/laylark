import {level} from '../assertions.js';

const limit=4*1024*1024;
const maxAttachmentsBytes=8*1024*1024;
const blobKeyRe=/^[A-Za-z0-9._-]{1,128}$/;
const utf8=new TextEncoder();

export const EMBED_CAPABILITIES=Object.freeze({
  envelope:'0.1',
  blobAttachments:true,
  maxControlBytes:limit,
  maxWorkspaceBytes:maxAttachmentsBytes,
  maxFiles:512
});

function isArrayBuffer(v) {
  return v instanceof ArrayBuffer || Object.prototype.toString.call(v)==='[object ArrayBuffer]';
}

function isPlainAttachmentMap(v) {
  if (!v || typeof v!=='object' || Array.isArray(v)) return false;
  const proto=Object.getPrototypeOf(v);
  if (proto!==Object.prototype && proto!==null) return false;
  const seenBuffers=new Set();
  let total=0;
  for (const [k,val] of Object.entries(v)) {
    if (!blobKeyRe.test(k) || !isArrayBuffer(val)) return false;
    if (seenBuffers.has(val)) return false;
    seenBuffers.add(val);
    total+=val.byteLength;
    if (total>maxAttachmentsBytes) return false;
  }
  return true;
}

const fields=new Map([
  ['check',['root','level']],['load',['source','files']],['load_envelope',['envelope','attachments']],
  ['view',['cx','cy','s']],['layer',['layer','visible']],['select',['box']],['highlight',['box']],['fit',[]]
]);

export function validate(type,data) {
  const keys=fields.get(type);
  if (!keys) throw Error('Unknown command');
  if (data===undefined && (type==='check' || type==='fit')) return;
  if (!data || typeof data!=='object' || Object.getPrototypeOf(data)!==Object.prototype ||
      Object.keys(data).some(k=>!keys.includes(k))) throw Error('Invalid '+type+' options');
  if (type==='check') {
    if ('root' in data && (typeof data.root!=='string' || !/^root:(0|[1-9]\d*)$/.test(data.root)))
      throw Error('Invalid top');
    if ('level' in data) level(data.level);
  } else if (type==='select' || type==='highlight') {
    const b=data.box;
    if (!Array.isArray(b) || b.length!==4 || !b.every(Number.isSafeInteger) ||
        b[0]>b[2] || b[1]>b[3]) throw Error('Expected ordered integer dbu box');
  } else if (type==='load') {
    if (Object.keys(data).length!==1 || ('source' in data && typeof data.source!=='string'))
      throw Error('Expected source or files');
  } else if (type==='load_envelope') {
    if (!keys.every(k=>Object.hasOwn(data,k)) || typeof data.envelope!=='string' ||
        data.envelope.length>limit || utf8.encode(data.envelope).length>limit ||
        !isPlainAttachmentMap(data.attachments))
      throw Error('Invalid load_envelope options');
  } else if (!keys.every(k=>Object.hasOwn(data,k))) throw Error('Missing '+type+' options');
}

export function parentOrigin(params) {
  const value=params.get('origin');
  if (params.getAll('origin').length===1 && /^https?:\/\//.test(value) && new URL(value).origin===value)
    return value;
  throw Error('Embed requires one explicit HTTP(S) parent origin');
}

export function receive(event,parent,origin,token) {
  const data=event.data;
  if (event.source!==parent || event.origin!==origin) return;
  if (typeof data==='string') {
    if (data.length>limit || utf8.encode(data).length>limit) return;
    let msg;
    try { msg=JSON.parse(data); } catch { return; }
    if (msg?.token===token && typeof msg.type==='string') return msg;
    return;
  }
  if (!data || typeof data!=='object' || Object.getPrototypeOf(data)!==Object.prototype) return;
  const keys=Object.keys(data);
  if (keys.length!==5 || data.laylark_envelope_v1!==true || data.type!=='load_envelope' ||
      data.token!==token || typeof data.envelope!=='string' || !Object.hasOwn(data,'attachments'))
    return;
  if (data.envelope.length>limit || utf8.encode(data.envelope).length>limit) return;
  if (!isPlainAttachmentMap(data.attachments)) return;
  return {type:'load_envelope',token,data:{envelope:data.envelope,attachments:data.attachments}};
}

export function connect(params) {
  const origin=parentOrigin(params),host=window.parent;
  if (host===window) throw Error('Embed requires a parent frame');
  const ancestor=location.ancestorOrigins?.[0];
  if (ancestor && ancestor!==origin) throw Error('Unexpected parent origin');
  const token=Array.from(crypto.getRandomValues(new Uint8Array(24)),x=>x.toString(16).padStart(2,'0')).join('');
  const emit=(type,data)=>host.postMessage(JSON.stringify({type,token,data}),origin);
  function listen(command) {
    window.addEventListener('message',event=>{
      const msg=receive(event,host,origin,token);
      if (!msg) return;
      try { validate(msg.type,msg.data); }
      catch (e) { emit('error',e.message);return; }
      command(msg);
    });
    emit('ready',EMBED_CAPABILITIES);
  }
  return {emit,listen};
}
