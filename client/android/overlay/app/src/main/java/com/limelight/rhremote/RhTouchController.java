package com.limelight.rhremote;

import android.os.Handler;
import android.os.Looper;
import android.view.MotionEvent;
import android.view.View;
import android.view.ViewConfiguration;
import com.limelight.nvstream.NvConnection;
import com.limelight.nvstream.input.MouseButtonPacket;

/** Touch-only logical-button compensation. Physical mouse events never enter this handler. */
public final class RhTouchController {
    interface TouchSink {void button(byte button,boolean down);void position(short x,short y,short width,short height);void relative(short x,short y);void scroll(short delta);void horizontalScroll(short delta);}
    private final TouchSink sink;private final View surface;private final boolean swapped;
    private final RhLocalCursor cursor;
    private boolean localCursorEnabled = true;
    public boolean localCursorEnabled(){return localCursorEnabled;}
    public void setLocalCursorEnabled(boolean enabled){cursor.hide();localCursorEnabled=enabled;}
    private final Handler handler=new Handler(Looper.getMainLooper());
    private final float slop,scrollSlop;private final boolean reverseScroll;private boolean active,multi,drag,secondary,primary,middle,trackpad,panMode,scrollMode;
    // Match Moonlight's absolute two-finger scroll gain: high-res wheel units per
    // view pixel, not per dp. Dividing by density makes high-density tablets slow.
    private static final float SCROLL_SCALE=3;
    private static final long CLICK_HOLD_MS=35L,DOUBLE_TAP_WINDOW_MS=400L,DOUBLE_CLICK_GAP_MS=40L;
    private final float doubleTapSlop,doubleTapDragSlop,doubleTapScrollSlop;
    private int scrollAxes;
    private float wheelX,wheelY,dragAnchorX,dragAnchorY;private boolean clickScrollMode;
    private int twoFingerMode;private float downX,downY,lastX,lastY,initialDistance,initialScale,centerX,centerY,initialPanX,initialPanY;
    private boolean hasTapAnchor,snappedTap;
    private float tapAnchorX,tapAnchorY;private long tapAnchorTime;
    private float scale=1,panX,panY;private long sequence;
    private java.util.function.DoubleConsumer transformListener;
    private final Runnable longPress=()->{if(active&&!multi&&!drag&&!panMode&&!scrollMode){if(snappedTap&&!trackpad)position(downX,downY);clearTapAnchor();secondary=true;button(false,true);}};
    public RhTouchController(NvConnection c,View view,RhProfile profile){this(new TouchSink(){public void button(byte b,boolean down){if(down)c.sendMouseButtonDown(b);else c.sendMouseButtonUp(b);}public void position(short x,short y,short w,short h){c.sendMousePosition(x,y,w,h);}public void relative(short x,short y){c.sendMouseMove(x,y);}public void scroll(short delta){c.sendMouseHighResScroll(delta);}public void horizontalScroll(short delta){c.sendMouseHighResHScroll(delta);}},view,profile);}
    RhTouchController(TouchSink output,View view,RhProfile profile){sink=output;surface=view;cursor=new RhLocalCursor(view);swapped=profile.swapButtons;trackpad=profile.trackpad;reverseScroll=profile.reverseScroll;float density=view.getResources().getDisplayMetrics().density;slop=12*density;scrollSlop=ViewConfiguration.get(view.getContext()).getScaledTouchSlop();doubleTapSlop=24*density;doubleTapDragSlop=Math.max(slop,16*density);doubleTapScrollSlop=Math.max(scrollSlop,16*density);surface.setPivotX(0);surface.setPivotY(0);}
    private void button(boolean main,boolean down){if(down&&trackpad&&localCursorEnabled&&!panMode&&!scrollMode)cursor.sendPosition(sink);byte b=(main^swapped)?MouseButtonPacket.BUTTON_LEFT:MouseButtonPacket.BUTTON_RIGHT;sink.button(b,down);}
    private static long eventTime(MotionEvent e){return e.getEventTime()>0?e.getEventTime():android.os.SystemClock.uptimeMillis();}
    private void clearTapAnchor(){hasTapAnchor=false;snappedTap=false;}
    private float sx(View source,MotionEvent e,int i){return source==surface?e.getX(i)*scale+surface.getLeft()+panX:e.getX(i);}
    private float sy(View source,MotionEvent e,int i){return source==surface?e.getY(i)*scale+surface.getTop()+panY:e.getY(i);}
    private void position(float x,float y){float px=(x-surface.getLeft()-panX)/scale,py=(y-surface.getTop()-panY)/scale;int w=surface.getWidth(),h=surface.getHeight();cursor.remember(px,py,w,h);if(w>0&&h>0)sink.position((short)Math.max(0,Math.min(w,px)),(short)Math.max(0,Math.min(h,py)),(short)w,(short)h);}
    private void apiPosition(float x,float y){position(x*scale+surface.getLeft()+panX,y*scale+surface.getTop()+panY);}
    public void setTransformListener(java.util.function.DoubleConsumer listener){transformListener=listener;}
    private void transform(){clearTapAnchor();panX=Math.max(surface.getWidth()*(1-scale),Math.min(0,panX));panY=Math.max(surface.getHeight()*(1-scale),Math.min(0,panY));surface.setScaleX(scale);surface.setScaleY(scale);surface.setTranslationX(panX);surface.setTranslationY(panY);if(transformListener!=null)transformListener.accept(scale);}
    public void resetZoom(){scale=1;panX=panY=0;transform();}
    public void setTrackpad(boolean value){cancel();trackpad=value;scrollMode=false;clickScrollMode=false;}
    public boolean isTrackpad(){return trackpad;}
    public boolean togglePan(){cancel();scrollMode=false;clickScrollMode=false;return panMode=!panMode;}
    public boolean isPanMode(){return panMode;}
    public void setScrollMode(boolean value){if(scrollMode==value)return;cancel();scrollMode=value;if(value){panMode=false;clickScrollMode=false;}}
    public boolean isScrollMode(){return scrollMode;}
    public void setClickScrollMode(boolean value){if(clickScrollMode==value)return;cancel();clickScrollMode=value;if(value){trackpad=false;scrollMode=false;panMode=false;}}
    public boolean isClickScrollMode(){return clickScrollMode;}
    public float scale(){return scale;}
    public org.json.JSONObject viewTransform(){return RhActions.obj("scale",scale,"x",panX,"y",panY);}
    public org.json.JSONObject surfaceSize(){return RhActions.obj("width",surface.getWidth(),"height",surface.getHeight());}
    private void cancelActive(){cursor.hide();handler.removeCallbacksAndMessages(null);sequence++;if(primary){button(true,false);primary=false;}if(secondary){button(false,false);secondary=false;}if(middle){sink.button(MouseButtonPacket.BUTTON_MIDDLE,false);middle=false;}active=drag=multi=snappedTap=false;wheelX=wheelY=0;scrollAxes=0;}
    public void cancel(){clearTapAnchor();cancelActive();}
    public void doubleClick(){
        cancel();
        button(true,true);primary=true;
        long token=++sequence;
        handler.postDelayed(()->{if(sequence==token&&primary){button(true,false);primary=false;}},CLICK_HOLD_MS);
        handler.postDelayed(()->{if(sequence==token){button(true,true);primary=true;}},CLICK_HOLD_MS+DOUBLE_CLICK_GAP_MS);
        handler.postDelayed(()->{if(sequence==token&&primary){button(true,false);primary=false;}},CLICK_HOLD_MS*2+DOUBLE_CLICK_GAP_MS);
    }
    private void middleClick(){sink.button(MouseButtonPacket.BUTTON_MIDDLE,true);middle=true;long token=++sequence;handler.postDelayed(()->{if(sequence==token&&middle){sink.button(MouseButtonPacket.BUTTON_MIDDLE,false);middle=false;}},80);}
    private void scrollBy(float dx,float dy){float direction=reverseScroll?-1:1;wheelX-=dx*SCROLL_SCALE*direction;wheelY+=dy*SCROLL_SCALE*direction;int horizontal=Math.max(-32767,Math.min(32767,(int)wheelX)),vertical=Math.max(-32767,Math.min(32767,(int)wheelY));if(horizontal!=0){sink.horizontalScroll((short)horizontal);wheelX-=horizontal;}if(vertical!=0){sink.scroll((short)vertical);wheelY-=vertical;}}
    private void scrollTouch(float x,float y){
        float threshold=snappedTap?doubleTapScrollSlop:scrollSlop;
        if(!drag){
            float dx=x-downX,dy=y-downY,distance=(float)Math.hypot(dx,dy);
            if(distance<=threshold)return;
            clearTapAnchor();
            handler.removeCallbacks(longPress);drag=true;
            // Consume the tap dead zone once. Sending all of it on activation
            // caused a visible jump, especially on high-density displays.
            lastX=downX+dx*threshold/distance;lastY=downY+dy*threshold/distance;
            scrollAxes=Math.abs(dy)>2*Math.abs(dx)?1:Math.abs(dx)>2*Math.abs(dy)?2:3;
        }
        scrollBy(scrollAxes==1?0:x-lastX,scrollAxes==2?0:y-lastY);
        lastX=x;lastY=y;
    }
    private void scrollTouchSamples(View source,MotionEvent event){
        // A slow UI frame may batch several touch samples. Keep their ordering
        // (and reversals) instead of turning the batch into one large wheel step.
        for(int i=0;i<event.getHistorySize();i++){
            float x=event.getHistoricalX(0,i),y=event.getHistoricalY(0,i);
            scrollTouch(source==surface?x*scale+surface.getLeft()+panX:x,source==surface?y*scale+surface.getTop()+panY:y);
        }
        scrollTouch(sx(source,event,0),sy(source,event,0));
    }
    public void inject(org.json.JSONObject args)throws org.json.JSONException{
        String gesture=args.getString("gesture");if(!java.util.Arrays.asList("tap","secondary","drag","scroll","pinch","swipe").contains(gesture))throw new IllegalArgumentException("unsupported gesture");
        int fingers=args.optInt("fingers",1);if(gesture.equals("swipe")&&(!clickScrollMode||fingers<1||fingers>2))throw new IllegalArgumentException("swipe requires click-scroll mode and one or two fingers");boolean mouseDrag=gesture.equals("drag")||gesture.equals("swipe")&&fingers==2;
        float x=(float)args.optDouble("x",surface.getWidth()/2f),y=(float)args.optDouble("y",surface.getHeight()/2f);if(!Float.isFinite(x)||!Float.isFinite(y)||x<0||y<0||x>surface.getWidth()||y>surface.getHeight())throw new IllegalArgumentException("invalid coordinates");
        cancel();
        // API and touch input share the same logical-button and coordinate mapping.
        if(gesture.equals("scroll")){int delta=args.optInt("delta",120);if(Math.abs((long)delta)>32767)throw new IllegalArgumentException("invalid scroll delta");String axis=args.optString("axis","vertical");if(axis.equals("horizontal"))sink.horizontalScroll((short)delta);else if(axis.equals("vertical"))sink.scroll((short)delta);else throw new IllegalArgumentException("axis must be vertical or horizontal");return;}
        if(gesture.equals("pinch")){float factor=(float)args.optDouble("factor",1.25);if(!Float.isFinite(factor)||factor<0.5||factor>2)throw new IllegalArgumentException("invalid zoom factor");scale=Math.max(1,Math.min(3,scale*factor));transform();return;}
        float endX=(float)args.optDouble("toX",x+100),endY=(float)args.optDouble("toY",y+100);
        if((mouseDrag||gesture.equals("swipe"))&&(!Float.isFinite(endX)||!Float.isFinite(endY)||endX<0||endY<0||endX>surface.getWidth()||endY>surface.getHeight()))throw new IllegalArgumentException("invalid drag destination");
        if(gesture.equals("swipe")&&fingers==1){apiPosition(x,y);scrollBy(endX-x,endY-y);return;}
        if(!scrollMode||!trackpad)apiPosition(x,y);if(scrollMode&&gesture.equals("tap")){middleClick();return;}if(scrollMode&&gesture.equals("drag")){scrollBy(endX-x,endY-y);return;}boolean main=!gesture.equals("secondary");button(main,true);primary=main;secondary=!main;
        long token=++sequence;
        if(mouseDrag){for(int i=1;i<=12;i++){final int step=i;handler.postDelayed(()->{if(sequence==token&&primary)apiPosition(x+(endX-x)*step/12,y+(endY-y)*step/12);},i*16L);}}
        handler.postDelayed(()->{if(sequence==token)cancel();},mouseDrag?240:80);
    }
    public boolean handle(View source,MotionEvent e){
        int action=e.getActionMasked();float x=sx(source,e,0),y=sy(source,e,0);
        if(action==MotionEvent.ACTION_DOWN){
            long now=eventTime(e);
            cancelActive();active=true;downX=lastX=x;downY=lastY=y;
            snappedTap=!panMode&&!scrollMode&&hasTapAnchor&&now>=tapAnchorTime&&(now-tapAnchorTime)<=DOUBLE_TAP_WINDOW_MS&&Math.hypot(x-tapAnchorX,y-tapAnchorY)<=doubleTapSlop;
            if(!snappedTap)clearTapAnchor();
            if(!trackpad&&!panMode)position(snappedTap?tapAnchorX:x,snappedTap?tapAnchorY:y);
            if(!panMode&&!scrollMode)handler.postDelayed(longPress,650);
            return true;
        }
        if(action==MotionEvent.ACTION_POINTER_DOWN){clearTapAnchor();if(clickScrollMode&&(!active||e.getPointerCount()>2)){cancel();return true;}handler.removeCallbacksAndMessages(null);if(primary){button(true,false);primary=false;}if(secondary){button(false,false);secondary=false;}if(middle){sink.button(MouseButtonPacket.BUTTON_MIDDLE,false);middle=false;}multi=true;twoFingerMode=0;if(clickScrollMode)drag=false;if(e.getPointerCount()==2){float x1=sx(source,e,1),y1=sy(source,e,1);initialDistance=(float)Math.hypot(x1-x,y1-y);initialScale=scale;centerX=(x+x1)/2;centerY=(y+y1)/2;lastX=centerX;lastY=centerY;dragAnchorX=x;dragAnchorY=y;initialPanX=panX;initialPanY=panY;}return true;}
        if(action==MotionEvent.ACTION_MOVE&&active){
            if(multi){if(e.getPointerCount()!=2)return true;float x1=sx(source,e,1),y1=sy(source,e,1),cx=(x+x1)/2,cy=(y+y1)/2;float ratio=(float)Math.hypot(x1-x,y1-y)/Math.max(1,initialDistance);
                if(twoFingerMode==0){if(Math.abs(ratio-1)>.08f)twoFingerMode=2;else if((scrollMode||clickScrollMode)?Math.hypot(cx-centerX,cy-centerY)>slop:Math.abs(cy-centerY)>slop)twoFingerMode=1;}
                if(twoFingerMode==2){scale=Math.max(1,Math.min(3,initialScale*ratio));panX=cx-surface.getLeft()-(centerX-surface.getLeft()-initialPanX)*scale/initialScale;panY=cy-surface.getTop()-(centerY-surface.getTop()-initialPanY)*scale/initialScale;transform();}
                else if(twoFingerMode==1){if(clickScrollMode){if(!primary){position(dragAnchorX,dragAnchorY);button(true,true);primary=true;}drag=true;position(dragAnchorX+cx-centerX,dragAnchorY+cy-centerY);}else if(scrollMode)scrollBy(cx-lastX,cy-lastY);else scrollBy(0,cy-lastY);}lastX=cx;lastY=cy;return true;
            }
            if(clickScrollMode){if(!secondary)scrollTouchSamples(source,e);return true;}
            if(scrollMode){scrollTouchSamples(source,e);return true;}
            if(panMode){panX+=x-lastX;panY+=y-lastY;transform();}
            else if(trackpad){float moveThreshold=snappedTap?doubleTapDragSlop:slop;if(!drag&&Math.hypot(x-downX,y-downY)>moveThreshold){clearTapAnchor();handler.removeCallbacks(longPress);drag=true;}if(drag&&(!localCursorEnabled||!cursor.move(x-lastX,y-lastY,scale,sink)))sink.relative((short)(x-lastX),(short)(y-lastY));}
            else if(!secondary){float dragThreshold=snappedTap?doubleTapDragSlop:slop;if(!drag&&Math.hypot(x-downX,y-downY)>dragThreshold){clearTapAnchor();handler.removeCallbacks(longPress);position(downX,downY);button(true,true);primary=true;drag=true;}if(drag)position(x,y);}
            lastX=x;lastY=y;return true;
        }
        if(action==MotionEvent.ACTION_POINTER_UP){if(clickScrollMode){cancel();return true;}handler.removeCallbacks(longPress);return true;}
        if(action==MotionEvent.ACTION_UP&&clickScrollMode&&active&&!multi&&!secondary&&(drag||Math.hypot(x-downX,y-downY)>(snappedTap?doubleTapScrollSlop:scrollSlop))){handler.removeCallbacks(longPress);scrollTouchSamples(source,e);clearTapAnchor();active=false;return true;}
        if(action==MotionEvent.ACTION_UP&&scrollMode){handler.removeCallbacks(longPress);if(active&&!multi){if(drag||Math.hypot(x-downX,y-downY)>scrollSlop){scrollTouchSamples(source,e);}else{if(!trackpad)position(downX,downY);middleClick();}}active=false;return true;}
        if(action==MotionEvent.ACTION_UP){handler.removeCallbacks(longPress);if(active&&!multi&&!drag&&!secondary&&!panMode){float clickX=snappedTap?tapAnchorX:downX,clickY=snappedTap?tapAnchorY:downY;if(!trackpad)position(clickX,clickY);hasTapAnchor=true;tapAnchorX=clickX;tapAnchorY=clickY;tapAnchorTime=eventTime(e);snappedTap=false;button(true,true);primary=true;long token=++sequence;handler.postDelayed(()->{if(sequence==token&&primary){button(true,false);primary=false;}},CLICK_HOLD_MS);}else{clearTapAnchor();if(primary){button(true,false);primary=false;}if(secondary){button(false,false);secondary=false;}}active=false;return true;}
        if(action==MotionEvent.ACTION_CANCEL){cancel();return true;}
        return true;
    }
}
