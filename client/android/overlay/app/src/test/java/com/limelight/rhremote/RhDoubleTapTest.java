package com.limelight.rhremote;

import android.app.Activity;
import android.os.Looper;
import android.view.*;
import android.widget.FrameLayout;
import com.limelight.nvstream.input.MouseButtonPacket;
import java.time.Duration;
import java.util.*;
import org.junit.*;
import org.junit.runner.RunWith;
import org.robolectric.*;
import org.robolectric.annotation.Config;
import static org.junit.Assert.*;

/** Double-tap coordinate snapping, slip protection, and floating doubleClick() tests. */
@RunWith(RobolectricTestRunner.class)
@Config(sdk=28,qualifiers="mdpi")
public class RhDoubleTapTest {
    final List<String> buttons=new ArrayList<>();
    final List<String> positions=new ArrayList<>();
    final List<String> relatives=new ArrayList<>();
    final List<Short> vertical=new ArrayList<>(),horizontal=new ArrayList<>();
    View surface;RhTouchController touch;

    void create(boolean swapped,boolean trackpad)throws Exception{
        buttons.clear();positions.clear();relatives.clear();vertical.clear();horizontal.clear();
        Activity a=Robolectric.buildActivity(Activity.class).setup().get();
        FrameLayout root=new FrameLayout(a);surface=new View(a);
        root.addView(surface,new FrameLayout.LayoutParams(800,600));
        a.setContentView(root);
        root.measure(View.MeasureSpec.makeMeasureSpec(800,View.MeasureSpec.EXACTLY),View.MeasureSpec.makeMeasureSpec(600,View.MeasureSpec.EXACTLY));
        root.layout(0,0,800,600);
        RhProfile p=RhProfile.fromJson("fixture",RhActions.obj("width",800,"height",600,"fps",30,"bitrateMbps",6,"codec","H.264","statistics",false,"swapButtons",swapped,"reverseScroll",false,"trackpad",trackpad));
        touch=new RhTouchController(new RhTouchController.TouchSink(){
            public void button(byte b,boolean down){buttons.add(b+":"+down);}
            public void position(short x,short y,short w,short h){positions.add(x+","+y);}
            public void relative(short x,short y){relatives.add(x+","+y);}
            public void scroll(short n){vertical.add(n);}
            public void horizontalScroll(short n){horizontal.add(n);}
        },surface,p);
    }

    void eventAt(long downTime,long eventTime,int action,float x,float y){
        MotionEvent e=MotionEvent.obtain(downTime,eventTime,action,x,y,0);
        e.setSource(InputDevice.SOURCE_TOUCHSCREEN);
        try{assertTrue(touch.handle(surface,e));}finally{e.recycle();}
    }

    void idle(long ms){Shadows.shadowOf(Looper.getMainLooper()).idleFor(Duration.ofMillis(ms));}

    @After public void cleanup(){if(touch!=null)touch.cancel();}

    @Test public void singleTapUsesDownCoordinatesInsteadOfLiftoffDrift()throws Exception{
        create(false,false);
        eventAt(100,100,MotionEvent.ACTION_DOWN,200,200);
        eventAt(100,120,MotionEvent.ACTION_MOVE,205,204);
        eventAt(100,130,MotionEvent.ACTION_UP,206,205);
        idle(50);
        assertEquals(Arrays.asList("200,200","200,200"),positions);
        assertEquals(Arrays.asList("1:true","1:false"),buttons);
    }

    @Test public void directModeDoubleAndTripleTapSnapToAnchorCoordinates()throws Exception{
        create(false,false);
        // Tap 1 at (200, 200)
        eventAt(100,100,MotionEvent.ACTION_DOWN,200,200);
        eventAt(100,120,MotionEvent.ACTION_UP,203,202);
        idle(45);
        positions.clear();

        // Tap 2 within 24dp and 400ms (distance = hypot(12, 10) ~= 15.6dp)
        eventAt(250,250,MotionEvent.ACTION_DOWN,212,210);
        eventAt(250,270,MotionEvent.ACTION_UP,215,213);
        idle(45);
        assertEquals(Arrays.asList("200,200","200,200"),positions);
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false"),buttons);
        positions.clear();

        // Tap 3 within 400ms of tap 2 still snaps to original anchor (200, 200)
        eventAt(450,450,MotionEvent.ACTION_DOWN,210,192);
        eventAt(450,470,MotionEvent.ACTION_UP,211,191);
        idle(45);
        assertEquals(Arrays.asList("200,200","200,200"),positions);
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false","1:true","1:false"),buttons);
    }

    @Test public void clickScrollModeProtectsSecondTapFromMicroSlipAndAllowsRealScroll()throws Exception{
        create(false,false);
        touch.setClickScrollMode(true);
        // Tap 1 at (300, 300)
        eventAt(100,100,MotionEvent.ACTION_DOWN,300,300);
        eventAt(100,120,MotionEvent.ACTION_UP,300,300);
        idle(45);
        positions.clear();

        // Tap 2 starts at (310, 305) and slips 12dp (> 8dp scrollSlop, <= 16dp doubleTapScrollSlop)
        eventAt(250,250,MotionEvent.ACTION_DOWN,310,305);
        eventAt(250,260,MotionEvent.ACTION_MOVE,322,305);
        eventAt(250,270,MotionEvent.ACTION_UP,322,305);
        idle(45);
        assertTrue("Second tap micro-slip should not scroll",vertical.isEmpty()&&horizontal.isEmpty());
        assertEquals(Arrays.asList("300,300","300,300"),positions);
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false"),buttons);

        // Moving > 16dp near the anchor activates scrolling instead of clicking
        buttons.clear();positions.clear();
        eventAt(400,400,MotionEvent.ACTION_DOWN,305,305);
        eventAt(400,420,MotionEvent.ACTION_MOVE,305,340);
        eventAt(400,430,MotionEvent.ACTION_UP,305,340);
        idle(45);
        assertTrue(buttons.isEmpty());
        assertFalse(vertical.isEmpty());
    }

    @Test public void trackpadModeProtectsSecondTapFromMicroRelativeDrift()throws Exception{
        // Relative trackpad (local cursor disabled)
        create(false,true);
        touch.setLocalCursorEnabled(false);
        eventAt(100,100,MotionEvent.ACTION_DOWN,250,250);
        eventAt(100,120,MotionEvent.ACTION_UP,252,251);
        idle(45);

        // Tap 2 slips 14dp (> 12dp slop, <= 16dp doubleTapDragSlop) -> no relative moves, emits click
        eventAt(240,240,MotionEvent.ACTION_DOWN,258,254);
        eventAt(240,250,MotionEvent.ACTION_MOVE,272,254);
        eventAt(240,260,MotionEvent.ACTION_UP,272,254);
        idle(45);
        assertTrue("Second tap micro-slip sent relative move: "+relatives,relatives.isEmpty());
        assertTrue("Trackpad mode must not send absolute positions",positions.isEmpty());
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false"),buttons);

        // Moving > 16dp resumes relative movement without clicking
        buttons.clear();
        eventAt(350,350,MotionEvent.ACTION_DOWN,258,254);
        eventAt(350,370,MotionEvent.ACTION_MOVE,280,254);
        eventAt(350,380,MotionEvent.ACTION_UP,280,254);
        idle(45);
        assertFalse(relatives.isEmpty());
        assertTrue(buttons.isEmpty());

        // Local cursor trackpad (local cursor enabled)
        create(false,true);
        touch.setLocalCursorEnabled(true);
        eventAt(100,100,MotionEvent.ACTION_DOWN,250,250);
        eventAt(100,120,MotionEvent.ACTION_UP,252,251);
        idle(45);

        // Tap 2 slips 14dp -> no local cursor move positions, emits two clicks
        eventAt(240,240,MotionEvent.ACTION_DOWN,258,254);
        eventAt(240,250,MotionEvent.ACTION_MOVE,272,254);
        eventAt(240,260,MotionEvent.ACTION_UP,272,254);
        idle(45);
        assertTrue("Second tap micro-slip moved local cursor: "+positions,positions.isEmpty());
        assertTrue(relatives.isEmpty());
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false"),buttons);

        // Moving > 16dp moves local cursor without clicking
        buttons.clear();
        eventAt(350,350,MotionEvent.ACTION_DOWN,258,254);
        eventAt(350,370,MotionEvent.ACTION_MOVE,280,254);
        eventAt(350,380,MotionEvent.ACTION_UP,280,254);
        idle(45);
        assertFalse(positions.isEmpty());
        assertTrue(relatives.isEmpty());
        assertTrue(buttons.isEmpty());
    }

    @Test public void anchorClearsOnTimeoutDistanceZoomModeChangeDragAndLongPress()throws Exception{
        // Timeout > 400ms
        create(false,false);
        eventAt(100,100,MotionEvent.ACTION_DOWN,150,150);
        eventAt(100,120,MotionEvent.ACTION_UP,150,150);
        idle(45);positions.clear();
        eventAt(530,530,MotionEvent.ACTION_DOWN,160,160);
        eventAt(530,550,MotionEvent.ACTION_UP,160,160);
        idle(45);
        assertEquals(Arrays.asList("160,160","160,160"),positions);

        // Distance > 24dp
        positions.clear();
        eventAt(650,650,MotionEvent.ACTION_DOWN,200,200);
        eventAt(650,670,MotionEvent.ACTION_UP,200,200);
        idle(45);
        assertEquals(Arrays.asList("200,200","200,200"),positions);

        // Zoom clears anchor (at 1.5x, surface 140,140 maps to screen 210,210 within 24dp of 200,200)
        positions.clear();
        touch.inject(RhActions.obj("gesture","pinch","factor",1.5));
        eventAt(750,750,MotionEvent.ACTION_DOWN,140,140);
        eventAt(750,770,MotionEvent.ACTION_UP,140,140);
        idle(45);
        assertEquals("140,140",positions.get(0));

        // Mode change clears anchor
        create(false,false);
        eventAt(100,100,MotionEvent.ACTION_DOWN,150,150);
        eventAt(100,120,MotionEvent.ACTION_UP,150,150);
        idle(45);
        touch.setClickScrollMode(true);
        positions.clear();
        eventAt(200,200,MotionEvent.ACTION_DOWN,160,160);
        eventAt(200,220,MotionEvent.ACTION_UP,160,160);
        idle(45);
        assertEquals(Arrays.asList("160,160","160,160"),positions);

        // Drag clears anchor
        create(false,false);
        eventAt(100,100,MotionEvent.ACTION_DOWN,150,150);
        eventAt(100,120,MotionEvent.ACTION_UP,150,150);
        idle(45);
        eventAt(200,200,MotionEvent.ACTION_DOWN,155,155);
        eventAt(200,220,MotionEvent.ACTION_MOVE,200,155);
        eventAt(200,240,MotionEvent.ACTION_UP,200,155);
        positions.clear();
        eventAt(300,300,MotionEvent.ACTION_DOWN,158,158);
        eventAt(300,320,MotionEvent.ACTION_UP,158,158);
        idle(45);
        assertEquals(Arrays.asList("158,158","158,158"),positions);

        // Long press uses actual finger down position and clears anchor
        create(false,false);
        eventAt(100,100,MotionEvent.ACTION_DOWN,150,150);
        eventAt(100,120,MotionEvent.ACTION_UP,150,150);
        idle(45);
        positions.clear();buttons.clear();
        eventAt(200,200,MotionEvent.ACTION_DOWN,162,162);
        idle(700);
        eventAt(200,900,MotionEvent.ACTION_UP,162,162);
        assertEquals(Arrays.asList("150,150","162,162"),positions);
        assertEquals(Arrays.asList("3:true","3:false"),buttons);
        positions.clear();
        eventAt(950,950,MotionEvent.ACTION_DOWN,165,165);
        eventAt(950,970,MotionEvent.ACTION_UP,165,165);
        idle(45);
        assertEquals(Arrays.asList("165,165","165,165"),positions);
    }

    @Test public void rapidDoubleTapBeforeFirstHoldReleasesBalancesButtonsCleanly()throws Exception{
        create(false,false);
        eventAt(100,100,MotionEvent.ACTION_DOWN,200,200);
        eventAt(100,110,MotionEvent.ACTION_UP,200,200);
        idle(15); // Before 35ms hold completes
        assertEquals(Collections.singletonList("1:true"),buttons);

        eventAt(125,125,MotionEvent.ACTION_DOWN,210,208);
        assertEquals(Arrays.asList("1:true","1:false"),buttons);
        eventAt(125,135,MotionEvent.ACTION_UP,210,208);
        idle(45);
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false"),buttons);
        assertEquals(Arrays.asList("200,200","200,200","200,200","200,200"),positions);
    }

    @Test public void floatingDoubleClickSendsBalancedSequenceHonorsSwapAndCancelsCleanly()throws Exception{
        create(false,false);
        touch.doubleClick();
        assertTrue("doubleClick must not move cursor",positions.isEmpty());
        assertEquals(Collections.singletonList("1:true"),buttons);
        idle(35);
        assertEquals(Arrays.asList("1:true","1:false"),buttons);
        idle(40);
        assertEquals(Arrays.asList("1:true","1:false","1:true"),buttons);
        idle(35);
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false"),buttons);

        // Swapped host uses secondary physical button (BUTTON_RIGHT = 3)
        create(true,false);
        touch.doubleClick();
        idle(120);
        assertTrue(positions.isEmpty());
        byte right=MouseButtonPacket.BUTTON_RIGHT;
        assertEquals(Arrays.asList(right+":true",right+":false",right+":true",right+":false"),buttons);

        // Cancel during hold 1
        create(false,false);
        touch.doubleClick();
        idle(15);
        touch.cancel();
        idle(150);
        assertEquals(Arrays.asList("1:true","1:false"),buttons);

        // Cancel during gap
        create(false,false);
        touch.doubleClick();
        idle(45);
        touch.cancel();
        idle(150);
        assertEquals(Arrays.asList("1:true","1:false"),buttons);

        // Cancel during hold 2
        create(false,false);
        touch.doubleClick();
        idle(85);
        touch.cancel();
        idle(150);
        assertEquals(Arrays.asList("1:true","1:false","1:true","1:false"),buttons);
    }
}
