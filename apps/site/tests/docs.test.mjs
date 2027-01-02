import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readdirSync,readFileSync,existsSync} from 'node:fs';
import path from 'node:path';
import {fileURLToPath} from 'node:url';
import {runInNewContext} from 'node:vm';
import links from '../src/docs/markdown-links.mjs';
import {decodeHtmlEntities} from '../src/docs/html-entities.mjs';
const docs = JSON.parse(readFileSync(new URL("../src/docs/documents.json", import.meta.url), "utf8"));
test('every navigation entry has an independent route in both languages',()=>{
 const slugs=new Set();
 for(const d of docs){assert(!slugs.has(d.slug));slugs.add(d.slug);for(const prefix of ['', 'zh/']){
  const path=`../src/pages/${prefix}guide/${d.slug}`;
  const files=['astro','md'].map(ext=>new URL(`${path}.${ext}`,import.meta.url)).filter(existsSync);
  assert.equal(files.length,1,`${prefix}${d.slug} must have exactly one route`);
  assert(d.title[prefix?'zh':'en']&&d.description[prefix?'zh':'en']);
 }}
});
test('documentation links use language and deployment base without touching external links',()=>{
 const make=()=>({children:[{type:'link',url:'/guide/dns#resolver'},{type:'link',url:'https://example.test/guide/dns'},{type:'link',url:'#section'},{type:'link',url:'/guidebook'}]});
 const zh=make();links({base:'/Crossbow/'})(zh,{path:'/repo/src/pages/zh/guide/a.md'});
 assert.deepEqual(zh.children.map(n=>n.url),['/Crossbow/zh/guide/dns#resolver','https://example.test/guide/dns','#section','/guidebook']);
 const en=make();links()(en,{path:'/repo/src/pages/guide/a.md'});assert.equal(en.children[0].url,'/guide/dns#resolver');
});
test('all former section links have routes after migration',()=>{
 const old=['quick-start','deeplink','proxy-vs-tun','engines','override','ports','lightweight','subscriptions','recovery','data-locations','tray-speed','notifications','linux','windows','troubleshooting','updates'];
 for(const id of old)assert(docs.some(d=>d.slug===id),id);
});
test('published script example preserves rules and removes deleted-node references',()=>{
 const src=readFileSync(new URL('../src/components/docs-content/override.astro',import.meta.url),'utf8').match(/const CODE_FILTER = `([\s\S]+?)`;/)[1];
 const main=runInNewContext(`${src};main`);
 const input={proxies:[{name:'JP-1'},{name:'US-1'}],'proxy-groups':[{name:'select',proxies:['JP-1','US-1','DIRECT']}],rules:['MATCH,select']};
 const result=main(input);assert.deepEqual(result.proxies,[{name:'JP-1'}]);assert.deepEqual(result['proxy-groups'][0].proxies,['JP-1','DIRECT']);assert.deepEqual(result.rules,['MATCH,select']);
 assert.throws(()=>main({proxies:[{name:'US-1'}]}),/No matching nodes/);
});
test('website sources contain no hardcoded Crossbow app version literals',()=>{
 const srcRoot=path.resolve(path.dirname(fileURLToPath(import.meta.url)),'../src');
 const walk=(dir)=>readdirSync(dir,{withFileTypes:true}).flatMap((entry)=>{
  const full=path.join(dir,entry.name);
  if(entry.isDirectory())return walk(full);
  return /\.(astro|tsx|ts|mjs|js|md)$/.test(entry.name)?[full]:[];
 });
 for(const file of walk(srcRoot)){
  const text=readFileSync(file,'utf8');
  assert.equal(/\bv0\.\d+(?:\.\d+)?\b|\b(?:mihomo|sing-box)\s+v?\d+(?:\.\d+)+/.test(text),false,`hardcoded app or kernel version in ${path.relative(srcRoot,file)}`);
 }
});
test('docs pagination positions previous and next links explicitly by role',()=>{
 const layout=readFileSync(new URL('../src/layouts/DocsLayout.astro',import.meta.url),'utf8');
 const css=readFileSync(new URL('../src/docs/docs.css',import.meta.url),'utf8');
 assert(layout.includes('class="docs-pagination-prev"'),'DocsLayout must mark previous link with docs-pagination-prev');
 assert(layout.includes('class="docs-pagination-next"'),'DocsLayout must mark next link with docs-pagination-next');
 assert(!/\.docs-pagination\s+a:last-child/.test(css),'docs.css must not rely on a:last-child for pagination alignment');
 assert(/\.docs-pagination-prev\s*\{[^}]*grid-column:\s*1;[^}]*text-align:\s*left;/.test(css),'previous link must align left in column 1');
 assert(/\.docs-pagination-next\s*\{[^}]*grid-column:\s*2;[^}]*text-align:\s*right;/.test(css),'next link must align right in column 2');
});
test('decodeHtmlEntities decodes hex, decimal, and named entities without double-decoding',()=>{
 assert.equal(decodeHtmlEntities('Website privacy &#x26; analytics'),'Website privacy & analytics');
 assert.equal(decodeHtmlEntities('It&#39;s &quot;quoted&quot; &amp; &lt;ok&gt; &apos;now&apos;'),'It\'s "quoted" & <ok> \'now\'');
 assert.equal(decodeHtmlEntities('A&nbsp;B'),'A\u00a0B');
 assert.equal(decodeHtmlEntities('&amp;#x26;'),'&#x26;');
});
