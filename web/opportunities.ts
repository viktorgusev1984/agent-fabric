import {repeats,type Example} from './repeats.js';
import {payback} from './payback.js';
import {assess,type Trial} from './specialization.js';

const el=(id:string)=>document.getElementById(id)!;
const input=(id:string)=>el(id) as HTMLInputElement;
const node=<K extends keyof HTMLElementTagNameMap>(tag:K,text='')=>{
  const n=document.createElement(tag); n.textContent=text; return n;
};
const button=(title:string,run:()=>void)=>{
  const b=node('button',title); b.onclick=run; return b;
};
async function readFile(file:File|undefined):Promise<unknown[]>{
  if(!file||file.size>2*1024*1024)throw Error('Выберите файл JSON до 2 МБ.');
  const rows:unknown=JSON.parse(await file.text());
  if(!Array.isArray(rows)||rows.length>10000)throw Error('Нужен массив до 10 000 примеров.');
  return rows;
}
function hasFields(row:unknown,strings:string[],flags:string[]):boolean{
  if(!row||typeof row!=='object')return false;
  const r=row as Record<string,unknown>;
  return strings.every(k=>typeof r[k]==='string'&&r[k].trim().length>0)
    &&flags.every(k=>typeof r[k]==='boolean');
}

let ticket=0;
let examples:Example[]=[];
const rejected=new Set<string>(),excluded=new Set<string>();
const scope=el('scope') as HTMLFieldSetElement;
function clearExamples(){
  ticket++;
  examples=[];
  el('groups').replaceChildren();
}
function reset(){
  excluded.clear();rejected.clear();
  el('reset').hidden=true;
}
function consent(){
  clearExamples();
  const off=!input('enabled').checked;
  scope.disabled=off;
  (el('analyze') as HTMLButtonElement).disabled=off;
  if(off){
    reset();
    for(const field of scope.querySelectorAll('input'))field.value='';
  }
}
input('enabled').onchange=consent;
scope.oninput=()=>{clearExamples();reset()};
input('enabled').checked=false;
consent();
const period=()=>{
  const from=input('from').valueAsNumber, until=input('until').valueAsNumber+86400000;
  return {project:input('project').value.trim(),client:input('client').value.trim(),from,until};
};
function renderGroups(){
  const target=el('groups');
  target.replaceChildren();
  if(!input('enabled').checked)return;
  el('reset').hidden=!rejected.size&&!excluded.size;
  const groups=repeats(()=>examples,{...period(),enabled:true,exclude:[...excluded],reject:[...rejected]});
  if(!groups.length)target.textContent='В выбранной области нет повторов.';
  for(const g of groups){
    const row=node('div');row.className='result';
    const list=node('details');
    list.append(node('summary','Случаи · '+g.ids.length));
    for(const id of g.ids){
      const line=node('div');line.className='row';
      line.append(node('strong',id),button('Исключить',()=>{excluded.add(id);renderGroups()}));
      list.append(line);
    }
    const bar=node('div');bar.className='row';
    bar.append(node('strong',g.task),button('Отклонить',()=>{rejected.add(g.task);renderGroups()}),
      button('Взять среднюю частоту',()=>{
        const {from,until}=period();
        input('count').value=String(Math.round(g.ids.length*30*86400000/(until-from)*100)/100);
        input('once').checked=false;
        update();
        input('count').focus();
      }));
    row.append(bar,list);target.append(row);
  }
}
el('reset').onclick=()=>{reset();if(examples.length)renderGroups()};
el('analyze').onclick=async()=>{
  clearExamples();
  const version=ticket;
  if(!input('enabled').checked)return;
  const {project,client,from,until}=period();
  if(!project||!client||!(from<until)){
    el('groups').textContent='Укажите проект, клиент и период в UTC.';
    return;
  }
  try{
    const rows=await readFile(input('history').files?.[0]);
    if(version!==ticket)return;
    if(!rows.every(r=>hasFields(r,['project','client','id','task'],[])&&Number.isFinite((r as Example).at)))throw Error();
    examples=(rows as Example[]).map(({project,client,id,task,at})=>({project,client,id,task,at}));
    renderGroups();
  }catch{if(version===ticket)el('groups').textContent='Проверьте размер и формат выгрузки.'}
};

const labels={setup:'Разовая подготовка',maintenance:'Поддержка в месяц',run:'Запуск',review:'Проверка',risk:'Риск ошибки'};
const variants=['Повторное использование','Адаптация','Создание'];
const number=(id:string)=>Number.isFinite(input(id).valueAsNumber)?input(id).valueAsNumber:null;
const fmt=(value:number|null)=>value===null?'—':value.toLocaleString('ru',{maximumFractionDigits:3});
function update(){
  variants.forEach((_,i)=>{
    const get=(k:keyof typeof labels)=>number(k+i);
    const c=payback({count:number('count'),labor:number('labor'),once:input('once').checked,
      setup:get('setup'),maintenance:get('maintenance'),run:get('run'),review:get('review'),risk:get('risk')});
    const result=el('cost'+i);
    const reason={ok:'Окупаемость · '+fmt(c.months)+' мес.',unknown:'Недостаточно данных',once:'Разовая работа',loss:'Не окупается'};
    const setup=get('setup');
    const total=setup!==null&&setup>=0&&c.monthly!==null?setup+c.monthly:null;
    result.replaceChildren(node('b',reason[c.reason]),node('p',
      'Вручную · '+fmt(c.manual)+'   /   Регулярные расходы · '+fmt(c.monthly)+'   /   Экономия в месяц · '+fmt(c.saving)+
      '   /   С подготовкой за первый месяц · '+fmt(total!==null&&Number.isFinite(total)?total:null)));
  });
}
variants.forEach((name,i)=>{
  const row=node('div');row.className='result';
  const fields=node('div');fields.className='fields';
  for(const [key,text] of Object.entries(labels)){
    const label=node('label',text);
    const field=node('input');field.type='number';field.min='0';field.step='any';field.id=key+i;
    label.append(field);fields.append(label);
  }
  const result=node('div');result.id='cost'+i;result.setAttribute('role','status');
  row.append(node('h3',name),fields,result);
  el('variants').append(row);
});
for(const e of document.querySelectorAll('input[type=number],#once'))e.addEventListener('input',update);
el('example').onclick=()=>{
  input('once').checked=false;
  for(const [id,value] of Object.entries({count:10,labor:8,setup2:120,maintenance2:10,run2:3,review2:0,risk2:0}))input(id).value=String(value);
  update();
};
update();

input('trials').onchange=async()=>{
  const file=input('trials').files?.[0];
  const out=el('verdict');out.replaceChildren();
  try{
    const rows=await readFile(file);
    if(file!==input('trials').files?.[0])return;
    if(!rows.every(r=>hasFields(r,['id','expected','baseline'],['training','inScope','usedCandidate'])&&typeof (r as Trial).candidate==='string'))throw Error();
    const result=assess(rows as Trial[]);
    out.append(node('strong',result.allowed?'Примеры пройдены':'Пилот заблокирован'),
      node('p','Внутри области · '+result.inside+'   /   Вне области · '+result.outside));
    if(!result.inside||!result.outside)out.append(node('p','Нужны независимые примеры внутри и вне области.'));
    if(result.failures.length)out.append(node('p','Ошибки · '+result.failures.join(', ')));
  }catch{if(file===input('trials').files?.[0])out.textContent='Проверьте размер и формат результатов.'}
};

