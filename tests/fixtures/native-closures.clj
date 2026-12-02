(ns portable.closures)

(def offset 2)
(defn offset-by [x] (+ x offset))
(defn make-adder "Capture a base while reading the offset on each call." [base]
  (fn [x] (+ (offset-by x) base)))

(def add-seven (make-adder 5))
(def offset 3)

(let [x "outer"
      forward (fn [] (fn [] x))
      x "inner"
      inner (fn [] x)]
  (prn [(add-seven 4) ((forward)) (inner) (= inner inner)
        (= (forward) (forward))]))

(defn countdown [n sum]
  (if (< 0 n)
    (let [next (inc sum)]
      (recur (- n 1) next))
    sum))

(prn [(countdown 3000 0)
      ((fn sum [n] (if (< 0 n) (+ n (sum (- n 1))) 0)) 4)
      ((fn [f x] {:answer (f x)}) inc 41)])

(prn (loop [n 0 f (fn [x] (if (< x 3) (recur (inc x)) x))]
       (if (< n 2) (recur (inc n) f) (f n))))

((do (prn :target)
     (fn [a b] (prn [:callee a b])))
 (do (prn :argument-one) 1)
 (do (prn :argument-two) 2))

(ns portable.caller)
(def offset "wrong namespace")
(prn (portable.closures/add-seven 0))
