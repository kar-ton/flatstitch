//! Прототип швидкого конвеєра (лише для вимірів).
use flatstitch_core::{*, features::*, graph::*, inputs::gather_input_paths, pipeline::*, canvas::*, bundle::*, ransac::*, tiff_out::Compression};
use opencv::{core::{self,Mat,Scalar}, imgproc, imgcodecs, prelude::*};
use rayon::prelude::*;
use std::time::Instant;
use std::arch::x86_64::*;

pub struct D8{ pub n:usize, pub d:Vec<i16> }
pub fn to_i16(d:&Descriptors)->D8{ match d { Descriptors::Float{data,..}=>D8{n:data.len()/128,d:data.iter().map(|&v|v as i16).collect()}, _=>D8{n:0,d:vec![]} } }
#[target_feature(enable="avx2")]
unsafe fn l2(a:*const i16,b:*const i16)->i32{
  let mut s=_mm256_setzero_si256();
  for k in 0..8{ let x=_mm256_sub_epi16(_mm256_loadu_si256(a.add(k*16) as _),_mm256_loadu_si256(b.add(k*16) as _)); s=_mm256_add_epi32(s,_mm256_madd_epi16(x,x)); }
  let s=_mm_add_epi32(_mm256_castsi256_si128(s),_mm256_extracti128_si256(s,1));
  let s=_mm_add_epi32(s,_mm_shuffle_epi32(s,0x4e)); let s=_mm_add_epi32(s,_mm_shuffle_epi32(s,0xb1)); _mm_cvtsi128_si32(s)
}
#[target_feature(enable="avx2")]
pub unsafe fn knn2(a:&D8,b:&D8,na:usize,nb:usize,ratio:f64)->Vec<(usize,usize)>{
  let (na,nb)=(na.min(a.n),nb.min(b.n)); let mut best=vec![(i32::MAX,i32::MAX,0u32);na];
  // блокування по кешу: 256 train-дескрипторів = 64 КБ
  for j0 in (0..nb).step_by(256){ let j1=(j0+256).min(nb);
    for i in 0..na{ let pa=a.d.as_ptr().add(i*128); let (mut m,mut n,mut ix)=best[i];
      for j in j0..j1{ let d=l2(pa,b.d.as_ptr().add(j*128)); if d<m {n=m;m=d;ix=j as u32} else if d<n {n=d} }
      best[i]=(m,n,ix); } }
  best.iter().enumerate().filter(|(_,&(m,n,_))| f64::from((m as f32).sqrt())<ratio*f64::from((n as f32).sqrt())).map(|(i,&(_,_,ix))|(i,ix as usize)).collect()
}
fn tm<R>(k:&str,f:impl FnOnce()->R)->R{let s=Instant::now();let r=f();eprintln!("FAST {k:<30} {:7.3} s",s.elapsed().as_secs_f64());r}

fn ncc(a:&Mat,b:&Mat,m:&Rigid,s:f64)->(f64,usize){ // a,b: мініатюри у масштабі 1/s; m: a->b
  let af=m.affine(); let (aw,ah,bw,bh)=(a.cols(),a.rows(),b.cols(),b.rows());
  let (da,db)=(a.data_typed::<u8>().unwrap(),b.data_typed::<u8>().unwrap());
  let (mut n,mut sa,mut sb,mut saa,mut sbb,mut sab)=(0f64,0.,0.,0.,0.,0.);
  for y in 2..ah-2{ for x in 2..aw-2{ let (u,v)=(af[0][0]*x as f64+af[0][1]*y as f64+af[0][2]/s, af[1][0]*x as f64+af[1][1]*y as f64+af[1][2]/s);
    if u<2.||v<2.||u>=(bw-3) as f64||v>=(bh-3) as f64{continue}
    let (iu,iv)=(u as usize,v as usize); let (fu,fv)=(u-iu as f64,v-iv as f64); let p=|yy:usize,xx:usize| db[yy*bw as usize+xx] as f64;
    let q=(p(iv,iu)*(1.-fu)+p(iv,iu+1)*fu)*(1.-fv)+(p(iv+1,iu)*(1.-fu)+p(iv+1,iu+1)*fu)*fv;
    let r=da[y as usize*aw as usize+x as usize] as f64; n+=1.;sa+=r;sb+=q;saa+=r*r;sbb+=q*q;sab+=r*q; }}
  if n<50.{return(0.,n as usize)} let c=sab-sa*sb/n; (c/((saa-sa*sa/n)*(sbb-sb*sb/n)).sqrt().max(1e-9),n as usize)
}
fn main(){
  let a:Vec<String>=std::env::args().collect(); let inp=gather_input_paths(&[a[1].clone()]); let out=a[2].clone();
  let get=|k:&str,d:f64|a[3..].iter().find_map(|s|s.strip_prefix(&format!("{k}="))).map(|v|v.parse().unwrap()).unwrap_or(d);
  let (ds,nf,pre,verify,comp)=(get("ds",2.),get("nf",2000.) as usize,get("pre",0.) as usize,get("verify",1.)>0.,get("comp",1.) as i32);
  let t0=Instant::now(); let n=inp.len();
  let pre2=get("pre2",pre as f64) as usize; let seq=get("cvthr",0.) as i32; if seq>0{core::set_num_threads(seq).unwrap();}
  // 1. одне декодування + ознаки, паралельно по тайлах
  let tiles:Vec<(Mat,Features,D8,Mat)>=tm("decode+gray+SIFT",||inp.par_iter().map(|p|{
     let b=std::fs::read(p).unwrap(); let img=imgcodecs::imdecode(&b.as_slice(),imgcodecs::IMREAD_COLOR_RGB).unwrap();
     let mut g=Mat::default(); imgproc::cvt_color(&img,&mut g,imgproc::COLOR_RGB2GRAY,0,core::AlgorithmHint::ALGO_HINT_DEFAULT).unwrap();
     let sm=image::downscale(&g,ds).unwrap(); let f=detect(&sm,Detector::Sift,nf).unwrap(); let q=to_i16(&f.descriptors); let th=image::downscale(&g,8.0).unwrap(); (img,f,q,th)}).collect());
  let pairs:Vec<(usize,usize)>=(0..n).flat_map(|i|(i+1..n).map(move|j|(i,j))).collect();
  let cand:Vec<(usize,usize)>= if pre>0 { tm("prefilter pairs",||pairs.par_iter().copied().filter(|&(i,j)|{ let (ti,tj)=(&tiles[i],&tiles[j]); let m=unsafe{knn2(&ti.2,&tj.2,pre,pre2,0.8)}; if m.len()<5{return false}
     let pt=|q:[f32;2]|Point::new(q[0] as f64*ds,q[1] as f64*ds); let s:Vec<Point>=m.iter().map(|&(x,_)|pt(ti.1.points[x])).collect(); let d:Vec<Point>=m.iter().map(|&(_,y)|pt(tj.1.points[y])).collect();
     estimate_rigid(&s,&d,&RansacParams{reproj_thresh:4.0,min_inliers:4,max_iters:500,..Default::default()}).is_some_and(|r|ncc(&ti.3,&tj.3,&r.model,8.0).0>0.3) }).collect()) } else {pairs.clone()};
  let edges:Vec<Edge>=tm("match+RANSAC",||cand.par_iter().filter_map(|&(i,j)|{
     let m=unsafe{knn2(&tiles[i].2,&tiles[j].2,usize::MAX,usize::MAX,0.75)}; if m.len()<8{return None}
     let pt=|q:[f32;2]|Point::new(q[0] as f64*ds,q[1] as f64*ds);
     let s:Vec<Point>=m.iter().map(|&(x,_)|pt(tiles[i].1.points[x])).collect(); let d:Vec<Point>=m.iter().map(|&(_,y)|pt(tiles[j].1.points[y])).collect();
     let r=estimate_rigid(&s,&d,&RansacParams{reproj_thresh:3.0,..Default::default()})?; if r.num_inliers<12{return None}
     let f=|v:&Vec<Point>|v.iter().zip(&r.inlier_mask).filter(|x|*x.1).map(|x|*x.0).collect::<Vec<_>>();
     Some(Edge{i,j,model:r.model,num_inliers:r.num_inliers,src_pts:f(&s),dst_pts:f(&d)})}).collect());
  let ne=edges.len();
  let edges:Vec<Edge>= if verify { tm("NCC verify",||edges.into_par_iter().filter(|e|{ let (c,k)=ncc(&tiles[e.i].3,&tiles[e.j].3,&e.model,8.0); if a.iter().any(|s|s=="dbg"){eprintln!("NCC {} {} inl={} ncc={c:.3} n={k}",e.i,e.j,e.num_inliers);} c>0.5 }).collect()) } else {edges};
  let sizes:Vec<Size>=tiles.iter().map(|t|image::size_of(&t.0)).collect();
  let reg=Registration{tiles:sizes.iter().map(|&size|TileInfo{size,depth:image::Depth::U8}).collect(),feature_counts:vec![],edges};
  let gr=tm("layout+BA",||layout_groups(&reg,&StitchOptions::default()));
  eprintln!("FAST pairs={} cand={} edges={ne}->{} groups={}",pairs.len(),cand.len(),reg.edges.len(),gr.len());
  eprintln!("FAST registration total {:.3}",t0.elapsed().as_secs_f64());
  let poses:Vec<String>=gr.iter().flat_map(|g|g.poses.iter().filter(|(k,_)|g.members.contains(k)).map(|(k,q)|format!("[{k},{},{},{}]",q.theta(),q.t.x,q.t.y)).collect::<Vec<_>>()).collect();
  let es:Vec<String>=reg.edges.iter().map(|e|format!("[{},{},{},{},{},{}]",e.i,e.j,e.num_inliers,e.model.theta(),e.model.t.x,e.model.t.y)).collect();
  if comp>0{ let g=&gr[0]; let img=tm("composite+compress (bands)",||bands(&tiles.iter().map(|t|&t.0).collect::<Vec<_>>(),g,comp)); 
    tm("write",||write(&out,g.layout.size,img,comp)); }
  eprintln!("FAST TOTAL {:.3}",t0.elapsed().as_secs_f64());
  println!("{{\"time\":{},\"groups\":{},\"poses\":[{}],\"edges\":[{}]}}",t0.elapsed().as_secs_f64(),gr.len(),poses.join(","),es.join(","));
}
const BAND:usize=128;
fn bands(t:&[&Mat],g:&GroupLayout,comp:i32)->Vec<Vec<u8>>{
  let Size{w:cw,h:ch}=g.layout.size; let nb=ch.div_ceil(BAND);
  (0..nb).into_par_iter().map(|b|{ let (y0,y1)=(b*BAND,((b+1)*BAND).min(ch)); let bh=y1-y0;
    let mut acc=vec![0f32;cw*bh*3]; let mut wt=vec![0f32;cw*bh];
    for &k in &g.members{ let a=&g.layout.affine[&k]; let sz=image::size_of(t[k]); let (bx0,by0,bx1,by1)=tile_bbox(sz,a,g.layout.size); let (ya,yb)=(by0.max(y0),by1.min(y1)); if ya>=yb||bx0>=bx1{continue}
      let inv=a.inverse(); let (tw,th)=(sz.w as f64,sz.h as f64);
      // відрізок x, де тайл перетинає смугу
      let (mut xa,mut xb)=(bx1,bx0); let span=|y:usize|->(usize,usize){ let (yy,mut lo,mut hi)=(y as f64,bx0 as f64,(bx1-1) as f64);
         for (c,d,mx) in [(inv.r[(0,0)],inv.r[(0,1)]*yy+inv.t.x,tw-1.),(inv.r[(1,0)],inv.r[(1,1)]*yy+inv.t.y,th-1.)]{ if c.abs()<1e-12{ if d< -1e-6||d>mx+1e-6{return(1,0)} } else { let (p,q)=((0.-d)/c,(mx-d)/c); lo=lo.max(p.min(q)); hi=hi.min(p.max(q)); } }
         if hi<lo{(1,0)}else{(lo.ceil() as usize,hi.floor() as usize)} };
      for y in ya..yb{ let (l,h)=span(y); if l<=h{xa=xa.min(l);xb=xb.max(h+1)} } if xa>=xb{continue}
      let af=a.affine(); let m=Mat::from_slice_2d(&[[af[0][0],af[0][1],af[0][2]-xa as f64],[af[1][0],af[1][1],af[1][2]-ya as f64]]).unwrap();
      let mut wr=Mat::default(); imgproc::warp_affine(t[k],&mut wr,&m,core::Size::new((xb-xa) as i32,(yb-ya) as i32),imgproc::INTER_CUBIC,core::BORDER_REPLICATE,Scalar::all(0.),core::AlgorithmHint::ALGO_HINT_DEFAULT).unwrap();
      let px=wr.reshape(1,0).unwrap(); let px=px.data_typed::<u8>().unwrap(); let lw=xb-xa; let ip=(2.0/tw.min(th)) as f32;
      for y in ya..yb{ let (l,h)=span(y); if l>h{continue} let r=(y-y0)*cw; let src=&px[(y-ya)*lw*3+(l-xa)*3..(y-ya)*lw*3+(h+1-xa)*3]; let n=h+1-l;
        let ar=&mut acc[(r+l)*3..(r+l+n)*3]; let wr=&mut wt[r+l..r+l+n];
        let (u0,du)=((inv.r[(0,0)]*l as f64+inv.r[(0,1)]*y as f64+inv.t.x) as f32,inv.r[(0,0)] as f32); let (v0,dv)=((inv.r[(1,0)]*l as f64+inv.r[(1,1)]*y as f64+inv.t.y) as f32,inv.r[(1,0)] as f32); let (tw,th)=(tw as f32-1.,th as f32-1.);
        for x in 0..n{ let (u,v)=(u0+du*x as f32,v0+dv*x as f32); let d=(u.min(tw-u).min(v.min(th-v))+1.0)*ip; let d2=d*d; let q=(d2*d2*d2).max(1e-20);
          wr[x]+=q; for c in 0..3{ ar[x*3+c]+=src[x*3+c] as f32*q; } } } }
    let mut o=vec![255u8;cw*bh*4]; for (i,&w) in wt.iter().enumerate(){ if w>0.{ let k=1./w; for c in 0..3{o[i*4+c]=(acc[i*3+c]*k+0.5) as u8} } else {o[i*4+3]=0} }
    match comp{1=>{let mut c=libdeflater::Compressor::new(libdeflater::CompressionLvl::new(1).unwrap()); let mut z=vec![0;c.zlib_compress_bound(o.len())]; let n=c.zlib_compress(&o,&mut z).unwrap(); z.truncate(n); z}
      2=>weezl::encode::Encoder::with_tiff_size_switch(weezl::BitOrder::Msb,8).encode(&o).unwrap(), _=>o}
  }).collect()
}
fn write(p:&str,s:Size,z:Vec<Vec<u8>>,comp:i32){ use std::io::Write; let _=Compression::Lzw; let mut f=std::io::BufWriter::with_capacity(1<<20,std::fs::File::create(p).unwrap());
  let mut pos=8u32; let mut off=vec![]; let mut cnt=vec![]; let body:usize=z.iter().map(|v|v.len()).sum(); let ifd=8+body as u32+(body as u32&1);
  f.write_all(b"II*\0").unwrap(); f.write_all(&ifd.to_le_bytes()).unwrap(); for v in &z{off.push(pos);cnt.push(v.len() as u32);pos+=v.len() as u32;f.write_all(v).unwrap();} if pos&1==1{f.write_all(&[0]).unwrap()}
  let n=z.len() as u32; let e:[(u16,u16,u32,u32);11]=[(256,4,1,s.w as u32),(257,4,1,s.h as u32),(258,3,4,ifd+2+11*12+4),(259,3,1,[1,8,5][comp as usize%3]),(262,3,1,2),(273,4,n,ifd+146),(277,3,1,4),(278,4,1,BAND as u32),(279,4,n,ifd+146+4*n),(284,3,1,1),(338,3,1,2)];
  f.write_all(&11u16.to_le_bytes()).unwrap(); for (t,y,c,v) in e{ f.write_all(&t.to_le_bytes()).unwrap();f.write_all(&y.to_le_bytes()).unwrap();f.write_all(&c.to_le_bytes()).unwrap();f.write_all(&v.to_le_bytes()).unwrap(); } f.write_all(&[0;4]).unwrap();
  for _ in 0..4{f.write_all(&8u16.to_le_bytes()).unwrap()} for v in off.iter().chain(&cnt){f.write_all(&v.to_le_bytes()).unwrap()} f.flush().unwrap(); }
