// Production profile dialogs with synthetic portable-policy reports; no files/network.
import assert from 'node:assert/strict';
import {mkdirSync} from 'node:fs';
import {startVite,stubSource,launchBrowser} from './verify-lib.mjs';
const out=process.env.CB_PACKAGE_EVIDENCE||'/tmp/cb607-ui';mkdirSync(out,{recursive:true});
const vite=await startVite(),browser=await launchBrowser(true);
try{
 const context=await browser.newContext({viewport:{width:1120,height:734}});await context.addInitScript(stubSource());await context.route('**/*',r=>new URL(r.request().url()).origin===new URL(vite.url).origin?r.continue():r.abort());const page=await context.newPage();const errors=[];page.on('pageerror',e=>errors.push(e.message));
 await page.goto(vite.url);await page.locator('.cb-system-foot').waitFor();
 await page.evaluate(()=>{const f=window.__cb.packageFixture={conflicts:0,fail:false,imports:0,cancels:0};window.__cb.setCommands({preview_config_package:()=>({id:'synthetic-preview',report:{added_profiles:2,replaced_profiles:1,added_overrides:1,replaced_overrides:0,selects_profile:true,added_process_rules:3,replaced_process_rules:1,added_rule_sets:2,replaced_rule_sets:1,policy_conflicts:f.conflicts,same_name_items:1,unverified_targets:1}}),import_config_package:()=>{f.imports++;if(f.fail)throw Error('pkg.errorCommit');},cancel_config_package:()=>{f.cancels++;},export_config_package:()=>false});});
 await page.locator('.cb-primary-nav button',{hasText:'配置'}).click();
 const openMenu=async()=>page.getByRole('button',{name:'备份与迁移',exact:true}).click();
 await openMenu();await page.getByRole('button',{name:'导出配置包',exact:false}).click();await page.locator('.cb-modal').waitFor();await page.screenshot({path:out+'/export.png'});await page.locator('.cb-modal').getByRole('button',{name:'取消',exact:true}).click();
 await openMenu();await page.getByRole('button',{name:'导入配置包',exact:false}).click();let dialog=page.locator('.cb-modal');await dialog.waitFor();
 if(!process.env.CB_PACKAGE_BEFORE){assert((await dialog.textContent()).includes('进程规则：新增 3'));assert((await dialog.textContent()).includes('规则集：新增 2'));}
 await page.screenshot({path:out+(process.env.CB_PACKAGE_BEFORE?'/before.png':'/preview.png')});
 await dialog.getByRole('button',{name:'取消',exact:true}).click();assert.equal(await page.evaluate(()=>window.__cb.packageFixture.imports),0);
 if(!process.env.CB_PACKAGE_BEFORE){
  await page.evaluate(()=>window.__cb.packageFixture.conflicts=1);await openMenu();await page.getByRole('button',{name:'导入配置包',exact:false}).click();await dialog.waitFor();assert(await dialog.getByRole('button',{name:'导入配置包',exact:true}).isDisabled());await page.screenshot({path:out+'/conflict.png'});await dialog.getByRole('button',{name:'取消',exact:true}).click();
  await page.evaluate(()=>{window.__cb.packageFixture.conflicts=0;window.__cb.packageFixture.fail=true;});await openMenu();await page.getByRole('button',{name:'导入配置包',exact:false}).click();await dialog.getByRole('button',{name:'导入配置包',exact:true}).click();await page.waitForFunction(()=>window.__cb.packageFixture.imports===1);await page.waitForFunction(()=>(window.__cb.payloadLog.notification_publish??[]).some(p=>p?.notice?.source==='pkg-import'&&p?.notice?.kind==='error'));await page.waitForTimeout(150);assert.equal(await dialog.count(),0);
  // Export/import notification lifecycle across zh and en.
  for(const [lang,menuLabel,exportEntry,exportBtn,importEntry,importBtn] of [
   ['zh','备份与迁移','导出配置包','选择保存位置','导入配置包','导入配置包'],
   ['en','Backup & migrate','Export config package','Choose Save Location','Import config package','Import Config Package'],
  ]){
   await page.evaluate(l=>{
    const f=window.__cb.packageFixture;f.exportMode='cancel';f.fail=false;
    window.__cb.payloadLog.notification_publish=[];window.__cb.payloadLog.notification_resolve=[];
    window.__cb.setCommands({export_config_package:()=>{if(f.exportMode==='fail')throw Error('pkg.errorWrite');return f.exportMode==='ok';}});
    window.__cb.emit('ui://lang',l);
   },lang);
   await page.getByRole('button',{name:menuLabel,exact:true}).click();
   await page.getByRole('button',{name:exportEntry,exact:false}).click();await dialog.waitFor();
   const passwordInputs=dialog.locator('input[type=password]');
   await passwordInputs.nth(0).fill('package-secret');
   await passwordInputs.nth(1).fill('package-secret');
   const startExp=await page.evaluate(()=>window.__cb.calls.export_config_package??0);
   await dialog.getByRole('button',{name:exportBtn,exact:true}).click();
   await page.waitForFunction(n=>(window.__cb.calls.export_config_package??0)>n,startExp);
   await page.waitForTimeout(80);
   assert.equal(await dialog.count(),1,`${lang}: export cancel must keep modal open`);
   assert.equal(await page.evaluate(()=>(window.__cb.payloadLog.notification_resolve??[]).filter(p=>p?.source==='pkg-export').length),0,`${lang}: export cancel must not resolve pkg-export`);
   assert.equal(await page.evaluate(()=>(window.__cb.payloadLog.notification_publish??[]).filter(p=>p?.notice?.source==='pkg-export').length),0,`${lang}: export cancel must not publish notice`);
   await page.evaluate(()=>{window.__cb.packageFixture.exportMode='fail';});
   await dialog.locator('input[type=password]').nth(0).fill('package-secret');
   await dialog.locator('input[type=password]').nth(1).fill('package-secret');
   await dialog.getByRole('button',{name:exportBtn,exact:true}).click();
   await page.waitForFunction(()=>(window.__cb.payloadLog.notification_publish??[]).some(p=>p?.notice?.source==='pkg-export'&&p?.notice?.kind==='error'));
   assert.equal(await dialog.count(),1,`${lang}: export failure must keep modal open`);
   await page.evaluate(()=>{window.__cb.packageFixture.exportMode='ok';});
   await dialog.locator('input[type=password]').nth(0).fill('package-secret');
   await dialog.locator('input[type=password]').nth(1).fill('package-secret');
   await dialog.getByRole('button',{name:exportBtn,exact:true}).click();
   await dialog.waitFor({state:'detached'});
   await page.waitForFunction(()=>(window.__cb.payloadLog.notification_resolve??[]).some(p=>p?.source==='pkg-export'));
   assert.equal(await page.evaluate(()=>(window.__cb.payloadLog.notification_publish??[]).filter(p=>p?.notice?.source==='pkg-export'&&(p?.notice?.kind==='success'||p?.notice?.kind==='info')).length),0,`${lang}: export success must not emit success/info notification`);
   await page.getByRole('button',{name:menuLabel,exact:true}).click();
   await page.getByRole('button',{name:importEntry,exact:false}).click();await dialog.waitFor();
   await dialog.getByRole('button',{name:importBtn,exact:true}).click();
   await dialog.waitFor({state:'detached'});
   await page.waitForFunction(()=>(window.__cb.payloadLog.notification_resolve??[]).some(p=>p?.source==='pkg-import'));
   assert.equal(await page.evaluate(()=>(window.__cb.payloadLog.notification_publish??[]).filter(p=>p?.notice?.source==='pkg-import'&&(p?.notice?.kind==='success'||p?.notice?.kind==='info')).length),0,`${lang}: import success must not emit success/info notification`);
  }
  // Encrypted import password prompt: missing password -> wrong password -> cancel -> valid password.
  await page.evaluate(()=>{
   const f=window.__cb.packageFixture;f.pendingCancels=0;f.fail=false;
   window.__cb.payloadLog.notification_publish=[];window.__cb.payloadLog.notification_resolve=[];
   window.__cb.setCommands({
    preview_config_package:(args)=>{
     const pwd=args?.password;
     if(!pwd)throw Error('pkg.errorPassword');
     if(pwd!=='pw1')throw Error('pkg.errorDecrypt');
     return {id:'sealed-preview',report:{added_profiles:1,replaced_profiles:0,added_overrides:0,replaced_overrides:0,selects_profile:false,added_process_rules:0,replaced_process_rules:0,added_rule_sets:0,replaced_rule_sets:0,policy_conflicts:0,same_name_items:0,unverified_targets:0}};
    },
    cancel_pending_config_package:()=>{f.pendingCancels++;},
   });
   window.__cb.emit('ui://lang','en');
  });
  await page.getByRole('button',{name:'Backup & migrate',exact:true}).click();
  await page.getByRole('button',{name:'Import config package',exact:false}).click();
  await dialog.waitFor();
  const importPwdInput=dialog.locator('input[type=password]');
  await importPwdInput.waitFor();
  assert(await dialog.getByRole('button',{name:'Import Config Package',exact:true}).isDisabled());
  await importPwdInput.fill('wrong');
  assert(!(await dialog.getByRole('button',{name:'Import Config Package',exact:true}).isDisabled()));
  await dialog.getByRole('button',{name:'Import Config Package',exact:true}).click();
  await page.waitForFunction(()=>(window.__cb.payloadLog.notification_publish??[]).some(p=>p?.notice?.source==='pkg-preview'&&p?.notice?.kind==='error'));
  assert.equal(await dialog.count(),1,'decrypt error must keep password modal open');
  await dialog.getByRole('button',{name:'Cancel',exact:true}).click();
  await dialog.waitFor({state:'detached'});
  await page.waitForFunction(()=>window.__cb.packageFixture.pendingCancels>=1);
  await page.getByRole('button',{name:'Backup & migrate',exact:true}).click();
  await page.getByRole('button',{name:'Import config package',exact:false}).click();
  await dialog.locator('input[type=password]').fill('pw1');
  await dialog.getByRole('button',{name:'Import Config Package',exact:true}).click();
  await page.waitForFunction(()=>document.querySelector('.cb-modal') && !document.querySelector('.cb-modal input[type=password]'));
  await dialog.getByRole('button',{name:'Cancel',exact:true}).click();
  await dialog.waitFor({state:'detached'});
  await page.evaluate(()=>{
   window.__cb.setCommands({
    preview_config_package:()=>({id:'synthetic-preview',report:{added_profiles:2,replaced_profiles:1,added_overrides:1,replaced_overrides:0,selects_profile:true,added_process_rules:3,replaced_process_rules:1,added_rule_sets:2,replaced_rule_sets:1,policy_conflicts:0,same_name_items:1,unverified_targets:1}}),
   });
  });
  await page.evaluate(()=>{window.__cb.emit('ui://lang','en');window.__cb.emit('ui://theme','dark');});await page.setViewportSize({width:880,height:560});await page.locator('.cb-backup-trigger').click();await page.locator('.cb-backup-menu-item').filter({hasText:/Import/i}).click();await dialog.waitFor();await page.screenshot({path:out+'/dark-small.png'});assert(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth));
 }
 assert.deepEqual(errors,[]);console.log('Portable-policy production dialog checks passed');
}finally{await browser.close();await vite.close();}
