import assert from 'node:assert/strict';
import {mkdirSync} from 'node:fs';
import {startVite,stubSource,launchBrowser} from './verify-lib.mjs';
const out=process.env.CB_GROUP_EVIDENCE||'/tmp/cb606-ui';mkdirSync(out,{recursive:true});
const vite=await startVite(),browser=await launchBrowser(true);
try{
 const context=await browser.newContext({viewport:{width:1120,height:734}});await context.addInitScript(stubSource());await context.route('**/*',r=>new URL(r.request().url()).origin===new URL(vite.url).origin?r.continue():r.abort());const page=await context.newPage(),errors=[];page.on('pageerror',e=>errors.push(e.message));await page.goto(vite.url);await page.locator('.cb-system-foot').waitFor();
 await page.evaluate(()=>{const f=window.__cb.groupFixture={groups:[],fail:false,readFail:false,changed:false,saves:0,reads:0};window.__cb.setCommands({proxies_test_snapshot:()=>({context:{revision:1,pid:4242},groups:[{name:'Existing',kind:'Selector',now:'A',nodes:[{name:'A',kind:'http',alive:true,delay_ms:12},{name:'B',kind:'http',alive:true,delay_ms:20}]}]}),custom_groups_get:()=>{f.reads++;if(f.readFail)throw Error('Synthetic read failed');return {groups:structuredClone(f.groups),sources:[['p','Synthetic source']],profile_id:'p',profile_name:'Synthetic source',candidates:['A','B'],context:f.changed?'new-source':'source',error:null,resolutions:f.groups.map(g=>[g.id,{members:g.membership==='filter'?['A','B'].filter(n=>n.toLowerCase().includes(g.filter.toLowerCase())):g.members,missing:[],error:null}])};},preview_custom_group:async({draft,sourceContext})=>{await new Promise(r=>setTimeout(r,60));if(f.changed||sourceContext!=='source')throw Error('Source changed; reload');return {members:draft.membership==='filter'?['A','B'].filter(n=>n.toLowerCase().includes(draft.filter.toLowerCase())):draft.members,missing:[],error:!draft.name?'Name required':draft.membership==='explicit'&&!draft.members.length?'No concrete nodes':null};},custom_groups_set:({groups})=>{f.saves++;if(f.fail)throw Error('Synthetic save failed');f.groups=structuredClone(groups);}});});
 await page.locator('.cb-primary-nav button',{hasText:'节点'}).click();await page.locator('.cb-proxies-page').waitFor();await page.locator('.cb-node-card').first().waitFor();
 if(process.env.CB_GROUP_BEFORE){await page.screenshot({path:out+'/before.png'});}else{
 // #634：入口在「策略组」标题行内，不再是标题与导航之间的独立一行。
 assert.equal(await page.locator('.cb-node-heading-actions button',{hasText:'自定义组'}).count(),1,'自定义组入口应在节点页右上角动作区');
 assert.equal(await page.locator('.cb-node-nav-head, .cb-node-custom-manage').count(),0,'侧栏不应再有入口行');
 await page.getByRole('button',{name:'自定义组',exact:true}).click();const dialog=page.locator('.cb-modal');await dialog.waitFor();
 await page.screenshot({path:out+'/list-entry.png'});
 assert.equal(await dialog.locator('.cb-modal-footer').count(),0,'空列表没有虚构底栏');
 assert.equal(await dialog.locator('.cb-custom-help[open]').count(),0,'说明默认折叠');
 const toolbarHeights=await dialog.locator('.cb-process-actions button').evaluateAll(bs=>bs.slice(0,2).map(b=>Math.round(b.getBoundingClientRect().height)));
 assert.equal(toolbarHeights.length,2,'工具条应有刷新与添加组');assert.equal(toolbarHeights[0],toolbarHeights[1],'刷新与添加组应同高');
 await page.getByRole('button',{name:'添加组',exact:true}).click();await dialog.getByRole('textbox',{name:'组名',exact:true}).fill('Personal');
 const combos=dialog.getByRole('combobox');await combos.nth(1).click();await page.getByRole('option',{name:'名称包含（非正则）',exact:true}).click();await dialog.getByRole('textbox',{name:'名称包含（非正则）',exact:true}).fill('A');await dialog.locator('.cb-custom-preview').getByText('A',{exact:true}).waitFor();await page.screenshot({path:out+'/preview.png'});
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.fail=true;f.readsBeforeFail=f.reads;});await dialog.getByRole('button',{name:'保存',exact:true}).click();await page.waitForFunction(()=>window.__cb.groupFixture.saves===1);await page.waitForFunction(()=>window.__cb.groupFixture.reads>window.__cb.groupFixture.readsBeforeFail);await page.waitForTimeout(150);assert.equal(await dialog.getByRole('textbox',{name:'组名',exact:true}).inputValue(),'Personal');await page.screenshot({path:out+'/failure.png'});
 await page.evaluate(()=>window.__cb.groupFixture.fail=false);await dialog.getByRole('button',{name:'保存',exact:true}).click();await dialog.getByRole('button',{name:'编辑',exact:true}).waitFor();await page.screenshot({path:out+'/list.png'});
 // #641: only separators between rows, never a trailing rule masquerading as a footer.
 const rowBorders=()=>dialog.locator('.cb-custom-list-row').evaluateAll(rows=>rows.map(row=>Number.parseFloat(getComputedStyle(row).borderBottomWidth)));
 assert.deepEqual(await rowBorders(),[0],'单行列表不应显示底部尾线');
 assert.equal(await dialog.locator('.cb-modal-footer').count(),0,'列表态不渲染公共 Modal 底栏');
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.groups=[f.groups[0],{...f.groups[0],id:'second',name:'Second'},{...f.groups[0],id:'third',name:'Third'}];});
 await dialog.getByRole('button',{name:'刷新',exact:true}).click();await dialog.locator('.cb-custom-list-row').nth(2).waitFor();
 assert.deepEqual(await rowBorders(),[1,1,0],'多行列表保留行间分隔，末行不画尾线');
 await page.screenshot({path:out+'/multi-row.png'});
 await page.evaluate(()=>{window.__cb.groupFixture.groups=window.__cb.groupFixture.groups.slice(0,1);});
 await dialog.getByRole('button',{name:'刷新',exact:true}).click();await page.waitForFunction(()=>document.querySelectorAll('.cb-custom-list-row').length===1);

 await dialog.getByRole('button',{name:'编辑',exact:true}).click();await page.evaluate(()=>window.__cb.groupFixture.changed=true);await dialog.getByRole('textbox',{name:'组名',exact:true}).fill('Personal updated');await dialog.locator('.cb-custom-preview').getByText('Source changed; reload',{exact:false}).waitFor();assert(await dialog.getByRole('button',{name:'保存',exact:true}).isDisabled());
 await page.evaluate(()=>window.__cb.emit('profile://switched','p'));
 await dialog.locator('.cb-draft-stale').waitFor();
 assert(await dialog.getByRole('button',{name:'保存',exact:true}).isDisabled(),'a changed source cannot reuse a preview from the original source');
 await page.evaluate(()=>{window.__cb.groupFixture.changed=false;window.__cb.emit('profile://switched','p');});
 await dialog.locator('.cb-custom-preview').getByText('A',{exact:true}).waitFor();
 assert(!(await dialog.getByRole('button',{name:'保存',exact:true}).isDisabled()),'restoring the original source should rerun preview and re-enable Save');
 await dialog.getByRole('button',{name:'取消',exact:true}).click();
 await page.evaluate(()=>{window.__cb.groupFixture.changed=false;window.__cb.emit('ui://lang','en');window.__cb.emit('ui://theme','dark');});await page.setViewportSize({width:880,height:560});await dialog.getByRole('button',{name:'Edit',exact:true}).click();await dialog.getByRole('textbox',{name:'Group name',exact:true}).waitFor();await dialog.locator('.cb-custom-preview').getByText('A',{exact:true}).waitFor();await page.screenshot({path:out+'/dark-small.png'});await dialog.getByRole('combobox').first().click();await page.getByRole('option',{name:'URL test',exact:true}).click();await dialog.getByRole('textbox',{name:'Test URL',exact:true}).waitFor();await dialog.locator('.cb-custom-preview').getByText('A',{exact:true}).waitFor();await page.screenshot({path:out+'/auto-small.png'});await dialog.getByRole('button',{name:'Save',exact:true}).scrollIntoViewIfNeeded();assert(await dialog.getByRole('button',{name:'Save',exact:true}).isVisible());await page.screenshot({path:out+'/auto-small-bottom.png'});assert(await dialog.evaluate(e=>e.scrollWidth<=e.clientWidth));await dialog.getByRole('button',{name:'Cancel',exact:true}).click();await dialog.getByRole('button',{name:'Edit',exact:true}).waitFor();
 assert.deepEqual(await rowBorders(),[0],'深色最小窗口列表也不显示尾线');
 await dialog.locator('.cb-custom-help summary').click();await page.screenshot({path:out+'/list-dark-small.png'});
 assert.equal(await dialog.locator('.cb-modal-footer').count(),0);
 await page.evaluate(()=>{window.__cb.emit('ui://lang','zh');window.__cb.emit('ui://theme','light');});
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.groups=[{id:'degraded',profile_id:'p',name:'AI',kind:'select',membership:'explicit',members:['A','Gone'],filter:'',url:'https://www.gstatic.com/generate_204',interval:300,tolerance:50}];});
 await page.evaluate(()=>{window.__cb.setCommands({custom_groups_get:()=>{const f=window.__cb.groupFixture;const c=['A','B'];return {groups:structuredClone(f.groups),sources:[['p','Synthetic source']],profile_id:'p',profile_name:'Synthetic source',candidates:c,context:f.changed?'new-source':'source',error:null,resolutions:f.groups.map(g=>{if(g.membership==='filter'){const m=c.filter(n=>n.toLowerCase().includes(g.filter.toLowerCase()));return [g.id,{members:m,missing:[],error:m.length?null:'No matching nodes'}];}const present=g.members.filter(m=>c.includes(m)),missing=g.members.filter(m=>!c.includes(m));return [g.id,{members:present,missing,error:missing.length?`自定义组「${g.name}」有 ${missing.length} 个节点已不在当前订阅中`:null}];})};},preview_custom_group:async({draft,sourceContext})=>{await new Promise(r=>setTimeout(r,40));if(window.__cb.groupFixture.changed||sourceContext!=='source')throw Error('Source changed; reload');const c=['A','B'];const present=draft.members.filter(m=>c.includes(m)),missing=draft.members.filter(m=>!c.includes(m));return {members:present,missing,error:!draft.name?'Name required':missing.length?`自定义组「${draft.name}」有 ${missing.length} 个节点已不在当前订阅中`:!present.length?'No concrete nodes':null};}});});
 await dialog.getByRole('button',{name:'刷新',exact:true}).click();
 await dialog.locator('.cb-custom-warn').getByText('Gone',{exact:false}).waitFor();
 await dialog.getByRole('button',{name:'编辑',exact:true}).click();
 await dialog.locator('.cb-custom-preview .cb-custom-warn').getByText('Gone',{exact:false}).waitFor();
 await dialog.locator('.cb-custom-preview').getByText('当前可用成员: A',{exact:false}).waitFor();
 assert(await dialog.getByRole('button',{name:'保存',exact:true}).isDisabled());
 await dialog.getByRole('button',{name:'移除失效节点',exact:true}).click();
 await dialog.locator('.cb-custom-preview').getByText('A',{exact:true}).waitFor();
 assert(!(await dialog.getByRole('button',{name:'保存',exact:true}).isDisabled()));
 await dialog.getByRole('button',{name:'保存',exact:true}).click();
 await dialog.getByRole('button',{name:'编辑',exact:true}).waitFor();
 assert.equal(await dialog.locator('.cb-custom-warn').count(),0);
 // #951: failed save reloads, and an unrelated addition permits a safe retry,
 // and reload failure must close editor into retry state without showing stale rows.
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.fail=false;f.readFail=false;f.conflictOnce=true;f.groups=[{id:'base',profile_id:'p',name:'Base',kind:'select',membership:'explicit',members:['A'],filter:'',url:'https://www.gstatic.com/generate_204',interval:300,tolerance:50}];window.__cb.setCommands({custom_groups_get:()=>{f.reads++;if(f.readFail)throw Error('Synthetic read failed');const c=['A','B'];return {groups:structuredClone(f.groups),sources:[['p','Synthetic source']],profile_id:'p',profile_name:'Synthetic source',candidates:c,context:'source',error:null,resolutions:f.groups.map(g=>[g.id,{members:g.membership==='filter'?c.filter(n=>n.toLowerCase().includes(g.filter.toLowerCase())):g.members,missing:[],error:null}])};},preview_custom_group:({draft})=>{const c=['A','B'];const members=draft.membership==='filter'?c.filter(n=>n.toLowerCase().includes(draft.filter.toLowerCase())):draft.members;return {members,missing:[],error:!draft.name?'Name required':!members.length?'No concrete nodes':null};},custom_groups_set:({expected,groups})=>{f.saves++;if(f.conflictOnce){f.conflictOnce=false;f.groups=[...f.groups,{id:'synced',profile_id:'p',name:'BackendSynced',kind:'select',membership:'explicit',members:['B'],filter:'',url:'https://www.gstatic.com/generate_204',interval:300,tolerance:50}];throw Error('Synthetic conflict');}if(f.fail)throw Error('Synthetic save failed');if(JSON.stringify(expected)!==JSON.stringify(f.groups))throw Error('Stale expected baseline');f.groups=structuredClone(groups);}});});
 await dialog.getByRole('button',{name:'刷新',exact:true}).click();
 await dialog.getByText('Base',{exact:true}).waitFor();
 await dialog.getByRole('button',{name:'添加组',exact:true}).click();
 await dialog.getByRole('textbox',{name:'组名',exact:true}).fill('Retried');
 await dialog.getByRole('combobox').nth(1).click();
 await page.getByRole('option',{name:'名称包含（非正则）',exact:true}).click();
 await dialog.getByRole('textbox',{name:'名称包含（非正则）',exact:true}).fill('A');
 await dialog.locator('.cb-custom-preview').getByText('A',{exact:true}).waitFor();
 await page.evaluate(()=>{window.__cb.groupFixture.readsBeforeConflict=window.__cb.groupFixture.reads;});
 await dialog.getByRole('button',{name:'保存',exact:true}).click();
 await page.waitForFunction(()=>window.__cb.groupFixture.reads>window.__cb.groupFixture.readsBeforeConflict);
 const cgNotice=await page.evaluate(()=>(window.__cb.payloadLog.notification_publish||[]).some(p=>(p.notice??p.input??p).source==='custom-groups-save'));
 assert(cgNotice,'failed custom group save must publish error notification');
 assert.equal(await dialog.getByRole('textbox',{name:'组名',exact:true}).inputValue(),'Retried','draft preserved when reload succeeds');
 await dialog.getByRole('button',{name:'保存',exact:true}).click();
 await dialog.getByText('BackendSynced',{exact:true}).waitFor();
 await dialog.getByText('Retried',{exact:true}).waitFor();
 // Reload failure after save failure closes editor into read-failed state without stale list rows.
 await dialog.getByRole('button',{name:'编辑',exact:true}).first().click();
 await dialog.getByRole('textbox',{name:'组名',exact:true}).fill('WillFailReload');
 await page.evaluate(()=>{window.__cb.groupFixture.fail=true;window.__cb.groupFixture.readFail=true;window.__cb.groupFixture.readsBeforeReloadFail=window.__cb.groupFixture.reads;});
 await dialog.getByRole('button',{name:'保存',exact:true}).click();
 await page.waitForFunction(()=>window.__cb.groupFixture.reads>window.__cb.groupFixture.readsBeforeReloadFail);
 await dialog.getByRole('button',{name:'重新获取状态',exact:true}).waitFor();
 assert.equal(await dialog.locator('.cb-custom-list-row').count(),0,'stale rows hidden in read-failed state');
 await page.evaluate(()=>{window.__cb.groupFixture.fail=false;window.__cb.groupFixture.readFail=false;});
 await dialog.getByRole('button',{name:'重新获取状态',exact:true}).click();
 await dialog.getByText('BackendSynced',{exact:true}).waitFor();
 // Failed remove when backend already deleted the group closes the editor instead of letting Save re-create it.
 const syncedRow=dialog.locator('.cb-custom-list-row').filter({hasText:'BackendSynced'});
 await syncedRow.getByRole('button',{name:'编辑',exact:true}).click();
 await dialog.getByRole('button',{name:'移除',exact:true}).waitFor();
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.readsBeforeRemoveConflict=f.reads;f.noticesBeforeRemoveConflict=(window.__cb.payloadLog.notification_publish||[]).filter(p=>(p.notice??p.input??p).source==='custom-groups-save').length;window.__cb.setCommands({custom_groups_set:()=>{f.saves++;f.groups=f.groups.filter(g=>g.id!=='synced');throw Error('Synthetic conflict');}});});
 await dialog.getByRole('button',{name:'移除',exact:true}).click();
 await page.waitForFunction(()=>window.__cb.groupFixture.reads>window.__cb.groupFixture.readsBeforeRemoveConflict);
 await dialog.getByRole('button',{name:'添加组',exact:true}).waitFor();
 assert.equal(await dialog.getByRole('button',{name:'重新获取状态',exact:true}).count(),0,'reload succeeded so retry button must not show');
 assert.equal(await dialog.getByText('BackendSynced',{exact:true}).count(),0,'deleted group removed from reloaded list');
 await dialog.getByText('Retried',{exact:true}).waitFor();
 const removeNoticeCount=await page.evaluate(()=>(window.__cb.payloadLog.notification_publish||[]).filter(p=>(p.notice??p.input??p).source==='custom-groups-save').length);
 assert(removeNoticeCount>await page.evaluate(()=>window.__cb.groupFixture.noticesBeforeRemoveConflict),'failed remove must publish error notification');
 // #985: background profile://updated refreshes list when idle, but freezes editing baseline
 // and warns when a draft is open so saving triggers backend conflict instead of silent overwrite.
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.fail=false;f.readFail=false;f.conflictOnce=false;f.staleNoticesBefore=(window.__cb.payloadLog.notification_publish||[]).filter(p=>(p.notice??p.input??p).source==='custom-groups-stale').length;f.groups=[{id:'g-base',profile_id:'p',name:'BaseGroup',kind:'select',membership:'explicit',members:['A'],filter:'',url:'https://www.gstatic.com/generate_204',interval:300,tolerance:50}];window.__cb.setCommands({custom_groups_set:({expected,groups})=>{f.saves++;f.lastExpected=structuredClone(expected);if(JSON.stringify(expected)!==JSON.stringify(f.groups))throw Error('Synthetic baseline conflict');f.groups=structuredClone(groups);}});});
 await page.evaluate(()=>window.__cb.emit('profile://updated','p'));
 await dialog.getByText('BaseGroup',{exact:true}).waitFor();
 assert.equal(await page.evaluate(()=>(window.__cb.payloadLog.notification_publish||[]).filter(p=>(p.notice??p.input??p).source==='custom-groups-stale').length),await page.evaluate(()=>window.__cb.groupFixture.staleNoticesBefore),'idle background refresh must not emit stale draft warning');
 await dialog.locator('.cb-custom-list-row').filter({hasText:'BaseGroup'}).getByRole('button',{name:'编辑',exact:true}).click();
 await dialog.getByRole('textbox',{name:'组名',exact:true}).fill('BaseGroupEdited');
 await dialog.locator('.cb-custom-preview').getByText('A',{exact:true}).waitFor();
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.saveNoticesBeforeStale=(window.__cb.payloadLog.notification_publish||[]).filter(p=>(p.notice??p.input??p).source==='custom-groups-save').length;f.groups=[{...f.groups[0],name:'Remote edit to BaseGroup'},{id:'g-remote',profile_id:'p',name:'RemoteGroup',kind:'select',membership:'explicit',members:['B'],filter:'',url:'https://www.gstatic.com/generate_204',interval:300,tolerance:50}];window.__cb.emit('profile://updated','p');});
 await dialog.locator('.cb-draft-stale').waitFor();
 assert((await page.evaluate(()=>(window.__cb.payloadLog.notification_publish||[]).filter(p=>(p.notice??p.input??p).source==='custom-groups-stale').length))>await page.evaluate(()=>window.__cb.groupFixture.staleNoticesBefore),'background update during edit must publish stale warning notification');
 await dialog.getByRole('button',{name:'继续编辑（保存时会冲突）',exact:true}).click();
 assert.equal(await dialog.locator('.cb-draft-stale').count(),0,'continuing edit hides stale banner while keeping baseline frozen');
 await dialog.getByRole('button',{name:'保存',exact:true}).click();
 await page.waitForFunction(()=>(window.__cb.payloadLog.notification_publish||[]).filter(p=>(p.notice??p.input??p).source==='custom-groups-save').length>window.__cb.groupFixture.saveNoticesBeforeStale);
 const cgExpectedLen=await page.evaluate(()=>window.__cb.groupFixture.lastExpected.length);
 assert.equal(cgExpectedLen,1,'save must submit frozen editing baseline, not refreshed server list');
 assert(await page.evaluate(()=>window.__cb.groupFixture.groups.some(g=>g.id==='g-remote')),'concurrent remote group must not be overwritten');
 const saves=await page.evaluate(()=>window.__cb.groupFixture.saves);
 await dialog.getByRole('button',{name:'保存',exact:true}).click();
 await page.waitForFunction(count=>window.__cb.groupFixture.saves>count,saves);
 assert.equal(await page.evaluate(()=>window.__cb.groupFixture.lastExpected[0]?.name),'BaseGroup','retry must still expect the original version of the edited group');
 assert.equal(await page.evaluate(()=>window.__cb.groupFixture.groups[0].name),'Remote edit to BaseGroup','retry must not overwrite edits to the same group');
 await dialog.locator('.cb-draft-stale').waitFor();
 await page.screenshot({path:out+'/stale-after-retry.png'});
 // Discard & reload closes editor and renders the updated backend list.
 await page.evaluate(()=>{const f=window.__cb.groupFixture;f.groups=[...f.groups,{id:'g-remote-2',profile_id:'p',name:'RemoteGroup2',kind:'select',membership:'explicit',members:['B'],filter:'',url:'https://www.gstatic.com/generate_204',interval:300,tolerance:50}];window.__cb.emit('profile://updated','p');});
 await dialog.locator('.cb-draft-stale').waitFor();
 await dialog.getByRole('button',{name:'放弃草稿并重载',exact:true}).click();
 await dialog.getByText('RemoteGroup2',{exact:true}).waitFor();
 assert.deepEqual(errors,[]);console.log('Custom group production checks passed');
 }
}finally{await browser.close();await vite.close();}
