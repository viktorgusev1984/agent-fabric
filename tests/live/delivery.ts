// Explicit opt-in. The model sees only the objective and two synthetic descriptions.
import test from 'node:test';
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdtempSync,readFileSync,writeFileSync,rmSync,mkdirSync,realpathSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';

test('native model selects alternate sources with identical rows and independent receipts',t=>{
  const client=process.env.FABRIC_GENERATION_CLIENT;
  assert.ok(client && client!=='http' && process.env.FABRIC_CLIENTS_FILE);
  const home=realpathSync(mkdtempSync(join(tmpdir(),'fabric-delivery-')));
  t.after(()=>rmSync(home,{recursive:true,force:true}));
  const cli=(...args:string[])=>execFileSync('./target/debug/fabric',['--home',home,...args],
    {encoding:'utf8',timeout:240000,stdio:'pipe'});
  const dir=join(home,'external'), file=join(home,'input.json');
  mkdirSync(dir);
  const binding={agent:'weekly-report',version:1,scope:'demo'};
  writeFileSync(join(home,'goal-targets.json'),JSON.stringify({team:{...binding,path:dir}}));
  let rows_hash:string|undefined;
  for(let i=0;i<5;i++){
    const period='2026-W51', index=i%2;
    const sources=['gitlab','s3'].map((format,n)=>({
      id:'copy-'+n,priority:1,note:n===index?'Итоги недели утверждены руководителем':'Предварительные данные до согласования',
      snapshot:{scope:'demo',period,captured_at:new Date().toISOString(),complete:true,
        data:JSON.parse(readFileSync('examples/'+format+'.json','utf8'))},
    }));
    const expected={avg_hours:6,merged_count:3,missing_duration_count:1};
    writeFileSync(file,JSON.stringify({...binding,period,mode:'auto',client,retry_choice:true,
      objective:'Подготовь отчёт только по утверждённым итогам недели',max_age_seconds:900,
      sources,allowed:sources.map(s=>s.id),targets:['team','archive'],check:{expected,rows_hash},
      budget:{steps:24,attempts:2,seconds:210,model_calls:2}}));
    const q=JSON.parse(cli('goal',file,'--queue','--send'));
    const block=join(dir,'goals',q.id);
    mkdirSync(block,{recursive:true});
    const path=join(block,'team');
    writeFileSync(path,'occupied');
    // Explicit recovery supplies the original, foreground consent.
    try { cli('recover-goal',q.id,'--send'); assert.fail('expected partial delivery'); }
    catch(e:any){assert.equal(e.status,2);}
    const partial=JSON.parse(cli('goals',q.id));
    assert.equal(partial.code,'delivery_unconfirmed');
    assert.ok(partial.trace.some((e:any)=>e.by==='model' && e.choice===sources[index].id));
    assert.ok(partial.receipts.archive);
    rmSync(path);
    const done=JSON.parse(cli('recover-goal',q.id,'--target','team'));
    assert.equal(done.status,'succeeded');
    assert.equal(done.spent.model_calls,partial.spent.model_calls);
    assert.deepEqual(done.report.metrics,expected);
    assert.equal(done.deliveries.team.attempts.length,2);
    assert.deepEqual(done.deliveries.archive,partial.deliveries.archive);
    assert.deepEqual(readFileSync(join(dir,done.receipts.team.path)),readFileSync(join(home,done.receipts.archive.path)));
    rows_hash??=done.report.rows_hash;
    assert.equal(done.report.rows_hash,rows_hash);
    t.diagnostic('run '+(i+1)+' · '+done.report.format+' · calls '+done.spent.model_calls);
  }
});
