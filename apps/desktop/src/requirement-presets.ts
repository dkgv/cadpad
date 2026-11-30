/**
 * Common requirement kinds as fill-in sentences. Each field is a blank in the
 * sentence; `guide` tells the assistant which rules to reach for.
 */
export type PresetField=
  {key:string;kind:'part'}
  |{key:string;kind:'number';placeholder:string;units:string[]}
  |{key:string;kind:'text';placeholder:string;optional?:boolean;suffix?:string};
export type PresetPiece=string|PresetField;
export type RequirementPreset={id:string;label:string;example:string;sentence:PresetPiece[];guide:string};

const part=(key:string):PresetField=>({key,kind:'part'});
const num=(key:string,placeholder:string,...units:string[]):PresetField=>({key,kind:'number',placeholder,units});

const ASSEMBLY='Parts from different models need an assembly that places them first: create it with place(), then point the claims at the assembly\'s parts.';

export const REQUIREMENT_PRESETS:RequirementPreset[]=[
  {
    id:'attach',label:'Attach',example:'Bracket attaches to Beam',
    sentence:[part('a'),'attaches to',part('b')],
    guide:'Kind: attachment. Check it with mounts (and take the bolt size from the text if given); cross-model mounts claims work directly without an assembly. For non-bolted attachments, use aligned, seated, press_fit or fit, whichever matches the text.',
  },
  {
    id:'clearance',label:'Clearance',example:'Door keeps 2 mm from Frame',
    sentence:[part('a'),'keeps at least',num('gap','2','mm'),'from',part('b')],
    guide:`Kind: clearance. Check it with min_clearance, gap or clear_of. ${ASSEMBLY}`,
  },
  {
    id:'collision',label:'No collision',example:'Lid never overlaps Box',
    sentence:[part('a'),'never overlaps',part('b')],
    guide:`Kind: collision. Check it with no_overlap (or interference). ${ASSEMBLY}`,
  },
  {
    id:'size',label:'Size',example:'Bracket fits within 120 × 80 × 40 mm',
    sentence:[part('a'),'fits within',num('x','120'),'×',num('y','80'),'×',num('z','40','mm')],
    guide:'Kind: size. Check it with extent, inside or fits_bed.',
  },
  {
    id:'motion',label:'Motion',example:'Door opens 110° without hitting Frame',
    sentence:[part('a'),'moves',num('travel','110','°','mm'),'without hitting',part('b')],
    guide:`Kind: motion. Check it with moves_freely, blocked or a joint measure over the stated range. ${ASSEMBLY}`,
  },
];
