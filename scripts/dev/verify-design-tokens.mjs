// #639: enforce the source contract, not a screenshot of today's CSS.
import assert from 'node:assert/strict';
import {readFileSync,readdirSync,realpathSync} from 'node:fs';
import path from 'node:path';
import {createRequire} from 'node:module';
import {fileURLToPath} from 'node:url';
const root=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../../apps/desktop/src');
const req=createRequire(realpathSync(path.join(root,'../node_modules/vite/package.json')));
const postcss=req('postcss');
const files=[];function walk(dir){for(const d of readdirSync(dir,{withFileTypes:true})){const f=path.join(dir,d.name);if(d.isDirectory())walk(f);else if(/\.(css|tsx|ts)$/.test(f)&&!f.endsWith('.test.mjs'))files.push(f)}}walk(root);
const compat=JSON.parse(readFileSync(new URL('./design-token-compat.json',import.meta.url),'utf8')).maximumReferences;
const compatCounts={};
const errors=[],definitions=new Set(["--cb-modal-width"]),references=[]; // Runtime API width prop, documented in DESIGN-SYSTEM.md.
const scalar=new Set(['font-size','font-family','font-weight','line-height','letter-spacing','border-radius','box-shadow','opacity']);
const keywords=/^(?:0|1|none|inherit|initial|unset|normal)$/;
const side='(?:top|bottom|left|right|inline(?:-start|-end)?|block(?:-start|-end)?)';
const paintProp=new RegExp(`^(?:color|background(?:-color)?|border(?:-${side})?(?:-color)?|outline(?:-color)?|fill|stroke)$`);
const strokeProp=new RegExp(`^(?:border(?:-${side})?(?:-width)?|outline(?:-width|-offset)?)$`);
const twSpacingLeadingRounded=/(?:^|[\s"'`])-?(?:m|mx|my|mt|mr|mb|ml|ms|me|p|px|py|pt|pr|pb|pl|ps|pe|gap|gap-x|gap-y|space-x|space-y)-(?:\d+(?:\.\d+)?|\[[\d.]+(?:px|rem|em)\])(?=$|[\s"'`])|(?:^|[\s"'`])leading-(?:\d+|none|tight|snug|normal|relaxed|loose|\[[\d.]+(?:px|rem|em)?\])(?=$|[\s"'`])|(?:^|[\s"'`])rounded(?:-(?:none|sm|md|lg|xl|2xl|3xl|full|\[[\d.]+(?:px|rem|em)\]))?(?=$|[\s"'`])/;
export function violations(prop,value){
 const issues=[];
 if(prop==='font'&&!keywords.test(value))issues.push('font shorthand must not hardcode type metrics');
 if(scalar.has(prop)&&!keywords.test(value)&&!value.includes('var('))issues.push('visual scalar must use a token');
 if(/^(?:padding|margin|gap|row-gap|column-gap)(?:-|$)/.test(prop)&&/(?<![\w.-])-?\d*\.?\d+px\b/.test(value))issues.push('spacing must use a token');
 if(paintProp.test(prop)&&/(#[\da-f]{3,8}\b|rgba?\()/i.test(value))issues.push('paint must use a token');
 if(strokeProp.test(prop)&&/(?<![\w.-])-?\d*\.?\d+px\b/.test(value))issues.push('stroke must use a token');
 if(/(?<![\w.-])\d*\.?\d+(?:ms|s)\b/.test(value.replace(/var\([^)]+\)/g,'')))issues.push('duration must use a token');
 return issues;
}
export function declarationViolations(relFile,prop){
 const issues=[];
 if(/^--(?:cb|font|z)-/.test(prop)&&relFile!=='styles/tokens.css')issues.push(`${prop} must be defined in styles/tokens.css`);
 if(prop.startsWith('--button-')&&relFile!=='components/Button/Button.css')issues.push(`${prop} is internal to components/Button/Button.css`);
 return issues;
}
export function tsxViolations(source){
 const issues=[];
 const code=source.replace(/\/\*[\s\S]*?\*\//g,'').replace(/(^|[^:])\/\/.*$/gm,'$1');
 if(/\b(?:fontSize|fontWeight|lineHeight|padding\w*|margin\w*|gap|rowGap|columnGap|border\w*|outline\w*)\s*:\s*(?:\d|["'][^"']*?\d+(?:\.\d+)?px\b)/.test(code))issues.push('literal inline typography/spacing/stroke');
 if(/text-\[[\d.]+px\]|(?<![\w-])text-(?:xs|sm|base|lg|xl|[2-9]xl)\b/.test(code))issues.push('literal Tailwind type scale');
 for(const m of code.matchAll(/\bclassName\s*=\s*(?:"([^"]*)"|'([^']*)'|\{`([^`]*?)`\})/g)){
  const cls=m[1]??m[2]??m[3]??'';
  if(twSpacingLeadingRounded.test(cls))issues.push('literal Tailwind spacing/leading/radius utility');
 }
 if(/["']#[\da-f]{3,8}["']/i.test(code))issues.push('inline palette');
 return issues;
}
// Negative and positive probes ensure the guard rejects every known hardcoding vector.
assert(violations('font-size','13px').length);
assert(violations('font','13px / 26px var(--cb-mono)').length);
assert.equal(violations('font','inherit').length,0);
assert(violations('border','1px solid var(--cb-line)').length);
assert(violations('border-inline-start','1px solid var(--cb-line)').length);
assert(violations('border-block','1px solid var(--cb-line)').length);
assert(violations('border-block-color','#ff0000').length);
assert(violations('outline-offset','-2px').length);
assert.equal(violations('outline-offset','calc(-1 * var(--cb-stroke-2))').length,0);
assert(violations('color','#fff').length);
assert(violations('padding','0 12px').length);
assert(violations('margin-inline','-12px').length);
assert(violations('transition','color 140ms ease-out').length);
assert(violations('transition','background 0.15s').length);
assert(violations('animation','cb-spin 1.2s linear infinite').length);
assert.equal(violations('transition','background var(--cb-duration-150)').length,0);
assert.equal(violations('font-size','var(--cb-type-body)').length,0);
assert.equal(violations('width','calc(100% - 32px)').length,0,'layout geometry is a separate contract');
assert(declarationViolations('styles/layout.css','--cb-page-pad-x').length);
assert.equal(declarationViolations('styles/tokens.css','--cb-page-pad-x').length,0);
assert(declarationViolations('pages/Proxies/Proxies.css','--button-bg').length);
assert.equal(declarationViolations('components/Button/Button.css','--button-bg').length,0);
assert(tsxViolations('<div style={{ borderBottom: "1px solid var(--cb-line)" }} />').length);
assert(tsxViolations('<div className="flex gap-2 mt-4" />').length);
assert(tsxViolations('<div className="leading-5 rounded-full" />').length);
assert.equal(tsxViolations('<div className="cb-row flex items-center" style={{ fontSize: "var(--cb-type-body)" }} />').length,0);
for(const file of files){const source=readFileSync(file,'utf8'),rel=path.relative(root,file).replace(/\\/g,'/');
 for(const m of source.matchAll(/var\((--cb-type-compat-[\w-]+)/g))compatCounts[m[1]]=(compatCounts[m[1]]||0)+1;
 if(file.endsWith('.css'))postcss.parse(source,{from:file}).walkDecls(d=>{
  if(d.prop.startsWith('--')){
   definitions.add(d.prop);
   for(const reason of declarationViolations(rel,d.prop))errors.push(`${rel}:${d.source.start.line}: ${reason}`);
  }
  if(rel!=='styles/tokens.css'&&!d.prop.startsWith('--'))for(const reason of violations(d.prop,d.value))errors.push(`${rel}:${d.source.start.line}: ${d.prop}: ${reason}`);
 });
 for(const m of source.matchAll(/var\((--(?:cb-|font-|z-)[\w-]+)/g))references.push({name:m[1],file});
 if(file.endsWith('.tsx')){
  for(const reason of tsxViolations(source))errors.push(`${rel}: ${reason}`);
 }
}
for(const r of references)if(!definitions.has(r.name))errors.push(`${path.relative(root,r.file)}: undefined ${r.name}`);
for(const [name,count]of Object.entries(compatCounts))if(count>(compat[name]??0))errors.push(`${name}: new legacy consumers are not allowed`);
assert.deepEqual([...new Set(errors)],[],'Design token contract violated');
console.log(`Design tokens passed: ${files.length} sources, ${definitions.size} definitions; hardcoding and undefined references checked.`);
