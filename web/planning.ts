type Part={id:string;result:string;mocks:string[];criteria:string[];after:string[]};
type Preparation={
  source:string;event:string;id:string;rev:number;remaining:number;ready:string;route:string|null;question?:string;
  spec:{goal:string;team?:string;project?:string;critical:boolean;parts:Part[];dependency?:string};
  inputs:Record<string,string>;approvals:Record<string,string>;available:string[];
  candidates:{agent:string;revision:number;diff:string[]}[];current?:{job:string;part:string};
  proofs:Record<string,{passed:boolean;version:string}>;
};
const stageNames={goal:'Цель',architecture:'Архитектура',contract:'Контракт',parts:'План частей'};
const states:Record<string,string>={
  'needs-info':'Нужно уточнение','wait-to-implement':'Ожидание зависимости',
  'ready-to-spec':'Нужно проектирование или согласование','ready-to-implement':'Готово к реализации',
  reuse:'Есть подходящая версия',create:'Создать новую версию',adapt:'Адаптировать версию'
};
type Target={team:string;project?:string};
type Selection=Target & {specification:string;rev:number;part:string};
export function planning(request:<T>(path:string,body:object)=>Promise<T>){
  const el=(id:string)=>document.getElementById(id)!;
  const field=(id:string)=>el(id) as HTMLInputElement|HTMLTextAreaElement;
  const editor=el('specEditor') as HTMLFieldSetElement;
  const message=field('message'),body=field('specBody'),review=el('specReview'),status=el('specStatus');
  const source=field('specSource'),event=field('specEvent');
  const picked=el('specPicked');
  let scope='',target:Target|undefined,current:Preparation|undefined,selection:Selection|undefined;
  let epoch=0;
  function detach(){
    selection=undefined;
    picked.hidden=true;
    message.readOnly=false;editor.disabled=!target;
  }
  el('specDetach').onclick=()=>{detach();message.value=''};
  function clear(){
    current=undefined;
    review.replaceChildren();
    status.textContent='';
    el('specReceipt').hidden=true;
    field('proofVersion').value=field('proofReceipt').value=field('proofOutcome').value='';
  }
  // An Enter key inside an optional field must not submit an unrelated job.
  editor.onkeydown=e=>{if(e.key==='Enter'&&e.target instanceof HTMLInputElement)e.preventDefault()};
  source.oninput=event.oninput=()=>{clear();body.value=''};
  body.oninput=()=>{
    review.replaceChildren();
    el('specReceipt').hidden=true;
    status.textContent='Изменения ещё не сохранены';
  };
  function row(text:string){
    const p=document.createElement('p');p.textContent=text;review.append(p);return p;
  }
  function button(label:string,run:()=>void){
    const b=document.createElement('button');b.type='button';b.textContent=label;b.onclick=run;
    review.append(b);
  }
  function display(v:Preparation){
    clear();
    current=v;
    body.value=JSON.stringify(v.spec,null,2);
    row('Версия '+v.rev+' · '+states[v.ready]+' · осталось попыток '+v.remaining);
    if(v.question)row(v.question);
    if(v.spec.dependency)row('Зависимость · '+v.spec.dependency);
    if(v.route)row(states[v.route]);
    for(const c of v.candidates)row(c.agent+' v'+c.revision+' · '+(c.diff.join(', ')||'совпадение'));
    if(!target||target.team!==v.spec.team||target.project!==(v.spec.project??undefined)){
      row('Для решений откройте указанную фабрику и проект. Если назначение отсутствует, укажите его в постановке.');return;
    }
    if(v.current){
      const a=document.createElement('a');a.textContent='Открыть задачу';a.href='#'+v.current.job;
      row('В работе · '+v.current.part+' ').append(a);
    }else if(v.spec.critical){
      for(const [stage,title] of Object.entries(stageNames)){
        if(v.approvals[stage]===v.inputs[stage])row(title+' · согласовано');
        else button('Согласовать · '+title,()=>void decide({stage,input:v.inputs[stage]}));
      }
    }
    const proof=el('proofPart') as HTMLSelectElement;
    proof.replaceChildren();
    for(const p of v.spec.parts){
      const evidence=v.proofs[p.id];
      const available=v.available.includes(p.id);
      row(p.id+' · '+p.result+' · '+(evidence?(evidence.passed?'принято':'возврат')+' · '+evidence.version:
        available?'доступно':'ожидание'));
      if(p.mocks.length)row('Проба на заглушках · '+p.mocks.join(', '));
      if(v.current?.part===p.id||available&&p.mocks.length)proof.add(new Option(p.id,p.id));
      if(!available||p.mocks.length||v.route==='reuse')continue;
      button('Выбрать часть · '+p.id,()=>{
        if(!target)return;
        selection={...target,specification:v.id,part:p.id,rev:v.rev};
        message.value=v.spec.goal;
        message.readOnly=true;
        picked.hidden=false;
        picked.querySelector('span')!.textContent=v.source+' / '+v.event+' · '+p.id+' · версия '+v.rev;
        (el('preparation') as HTMLDetailsElement).open=false;
        editor.disabled=true;
      });
    }
    el('specReceipt').hidden=!proof.length;
  }
  async function submit(action:string,params:object){
    const ticket=++epoch;
    editor.disabled=true;
    status.textContent='Проверяю…';
    try{
      const data=await request<Preparation>('factories/'+action,params);
      if(ticket===epoch)display(data);
    }catch(error){if(ticket===epoch)status.textContent=String(error)}
    finally{if(ticket===epoch)editor.disabled=false}
  }
  function decide(fields:object){
    if(current)return submit('decision',{id:current.id,rev:current.rev,...fields});
  }
  const key=()=>({source:source.value.trim(),event:event.value.trim()});
  el('specLoad').onclick=()=>void submit('prepare',key());
  el('specSave').onclick=()=>{
    try{void submit('prepare',{...key(),rev:current?.rev,spec:JSON.parse(body.value)})}
    catch{status.textContent='Проверьте синтаксис JSON.'}
  };
  el('specRecord').onclick=()=>{
    const outcome=field('proofOutcome').value;
    if(!outcome){status.textContent='Выберите итог проверки.';return}
    void decide({part:field('proofPart').value,passed:outcome==='yes',version:field('proofVersion').value.trim(),receipt:field('proofReceipt').value.trim()});
  };
  el('specTemplate').onclick=()=>{
    clear();
    body.value=JSON.stringify({...target,goal:message.value.trim()||'Выгрузка CSV',scope:'Демонстрационные данные',
      critical:true,budget:3,criteria:['Есть номер заявки'],architecture:'Локальный экспорт',
      contract:{inputs:[],output:'CSV',client:'local',allowed_plans:[]},
      parts:[{id:'sample',result:'Пример',mocks:['source'],criteria:['Есть заголовок']},
        {id:'export',after:['sample'],result:'Выгрузка',criteria:['Есть номер заявки']}]},null,2);
  };
  return {
    select(key:string,value:Target|undefined){
      if(scope===key)return;
      ++epoch;scope=key;target=value;
      if(selection)message.value='';
      detach();clear();editor.disabled=!target;
      body.value=event.value='';source.value='owner';
      (el('preparation') as HTMLDetailsElement).open=false;
    },
    selected(team:string,project?:string){
      if(!selection)return {};
      if(selection.team!==team||selection.project!==project)return null;
      const {specification,rev,part}=selection;
      return {specification,rev,part};
    }
  };
}
