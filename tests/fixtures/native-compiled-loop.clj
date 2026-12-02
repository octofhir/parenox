(ns portable.compiled-loop)

(defn sequential []
  (let [outside 40]
    (loop [a (do (prn [:init-a outside]) 0)
           b (do (prn [:init-b a]) (+ a 10))
           n (do (prn [:init-n b]) 3)]
      (let [a (+ a 1)]
        (if (< 0 n)
          (recur (do (prn [:left b]) b)
                 (do (prn [:right a]) a)
                 (- n 1))
          [a b n outside])))))

(prn [:sequential (sequential)])

(defn captures []
  (loop [n 2 previous nil last nil]
    (if (< 0 n)
      (let [next (- n 1)
            n (+ 10 n)]
        (recur next last (fn [] n)))
      [(previous) (last)])))

(prn [:captures (captures)])

(defn nested [n total]
  (let [inner (loop [a (loop* [j n]
                        (if (< 0 j) (recur (- j 1)) 3))
                     b (inc a)]
                (if (< 0 a) (recur (- a 1) (+ b a)) b))]
    (if (< 0 n)
      (recur (- n 1) (+ total inner))
      [total inner])))

(prn [:nested (nested 2 0)])

(defn pack [a b c] [a b c])

(defn staged []
  [:vector-before
   (pack :arg-before
         (loop [i 2] (if (< 0 i) (recur (- i 1)) :middle))
         :arg-after)
   (loop* [i 1] (if (< 0 i) (recur (- i 1)) :second-loop))
   (loop [a 0 b 0]
     (if (= a 0)
       (recur 1 (loop [i 3] (if (< 0 i) (recur (- i 1)) 5)))
       [a b]))])

(prn [:staged (staged)])
(prn [:zero ((fn [] [(loop [] :ok) (loop* [] :also-ok) (loop []) (loop* [])]))])
